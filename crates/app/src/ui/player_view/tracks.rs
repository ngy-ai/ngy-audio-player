//! 曲目行上的动作：移除、连文件一起删、定位文件、跨歌单添加 / 移动、拖动换序。

use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::*;

use ngy_audio_engine::engine::same_track;
use ngy_audio_engine::meta::TrackMeta;

use crate::shell;

use super::view::PlayerView;

impl PlayerView {
    /// 从当前歌单移除一行；移掉的正是正在播的那首就停下，
    /// 免得界面已经没这首歌、引擎还在出声。
    pub(super) fn remove_track(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(track) = self.active_tracks().get(index).cloned() else {
            return;
        };
        self.playlists[self.active].remove_at(index);
        self.refresh_view();
        self.forget_track(&track);
        self.save_library();
        cx.notify();
    }

    /// 一首从歌单里删掉之后的收尾。
    ///
    /// 只在它正是当前曲目时动手：连同播放列表一起摘掉再停，否则「停下来」之后
    /// 按播放又会把那首已经不显示的曲子放出来。
    pub(super) fn forget_track(&mut self, track: &TrackMeta) {
        if self
            .playing
            .as_ref()
            .is_some_and(|playing| same_track(playing, track))
        {
            self.queue.retain(|queued| !same_track(queued, track));
            self.sync_engine_queue();
            self.stop_if_playing(track);
        }
    }

    /// 曲目从界面消失时中止播放，否则界面已经没这首歌、引擎还在响。
    pub(super) fn stop_if_playing(&mut self, track: &TrackMeta) {
        if self
            .playing
            .as_ref()
            .is_some_and(|playing| same_track(playing, track))
        {
            self.playing = None;
            self.cover = None;
            self.cover_for = None;
            // 曲目都删掉了，歌词也不能留在屏幕上。
            self.clear_lyrics();
            if let Some(player) = &self.player {
                player.stop();
            }
        }
    }

    /// 右键菜单「从本地删除」：删文件不可撤销，先确认再动手。
    pub(super) fn confirm_delete_track_file(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.active_tracks().get(index).cloned() else {
            return;
        };
        let title = track.title.clone();
        let path = track.path.display().to_string();
        let view = cx.entity().downgrade();

        window.open_alert_dialog(cx, move |alert, _, _| {
            alert
                .confirm()
                .close_button(true)
                .title("从本地删除")
                .description(format!(
                    "确定删除「{title}」吗？磁盘上的文件会被一起删掉，无法撤销。\n{path}"
                ))
                .ok_text("删除")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("取消")
                .on_ok({
                    let view = view.clone();
                    let track = track.clone();
                    move |_, _, cx| {
                        if let Some(view) = view.upgrade() {
                            view.update(cx, |this, cx| this.delete_track_file(&track, cx));
                        }
                        true
                    }
                })
        });
    }

    /// 删掉磁盘上的文件，并把同一份素材从所有歌单里清掉。
    ///
    /// 文件都没了，别的歌单里再留着只会是一行点不开的曲目；文件已经不在
    /// （比如被资源管理器删过）也算成功，一样把行清掉。
    pub(super) fn delete_track_file(&mut self, track: &Arc<TrackMeta>, cx: &mut Context<Self>) {
        match std::fs::remove_file(&track.path) {
            Ok(()) => {
                self.drop_track_everywhere(track);
                self.notice = Some((
                    format!("已删除「{}」和磁盘上的文件", track.title),
                    Instant::now(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.drop_track_everywhere(track);
                self.notice = Some(("文件本来就不在了，已从歌单移除".into(), Instant::now()));
            }
            // 删不掉就保留这一行：用户还能去「定位文件」看看是被占用还是只读。
            Err(error) => {
                self.notice = Some((
                    format!("删除文件失败：{error}（只读或被占用时先处理掉再试）"),
                    Instant::now(),
                ));
            }
        }
        cx.notify();
    }

    /// 把一份素材从所有歌单和播放列表里摘掉并保存。正在播的话顺手停下。
    ///
    /// 播放列表也得清：文件都没了，留着只会让引擎播到一半报错。
    fn drop_track_everywhere(&mut self, track: &TrackMeta) {
        for list in &mut self.playlists {
            list.retain(|existing| !same_track(existing, track));
        }
        self.queue.retain(|queued| !same_track(queued, track));
        self.refresh_view();
        self.sync_engine_queue();
        self.stop_if_playing(track);
        self.save_library();
    }

    pub(super) fn remove_current(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.current_index() {
            self.remove_track(index, cx);
        }
    }

    /// 在文件管理器里定位某一首（Windows 上是「打开所在文件夹并选中」）。
    pub(super) fn reveal_track(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(track) = self.active_tracks().get(index) else {
            return;
        };
        if let Err(error) = shell::reveal(&track.path) {
            self.notice = Some((format!("定位文件失败：{error:#}"), Instant::now()));
            cx.notify();
        }
    }

    /// 把某一首的文件路径复制到剪贴板，方便贴进终端或别的程序里。
    pub(super) fn copy_track_path(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(track) = self.active_tracks().get(index) else {
            return;
        };
        let path = track.path.display().to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
        self.notice = Some((format!("已复制文件位置：{path}"), Instant::now()));
        cx.notify();
    }

    /// 往另一张歌单里追加一首；返回 `(歌单名, 那边本来就有这首吗)`。
    ///
    /// `added` 是这首在原歌单里的加入时刻：歌单之间挪动不该把它变成一个「新加入」。
    /// 返回 `None` 表示歌单已经不存在了（菜单弹出后才被删掉），调用方什么也不用做。
    fn push_to_playlist(
        &mut self,
        list_id: u64,
        track: &Arc<TrackMeta>,
        added: Option<SystemTime>,
    ) -> Option<(String, bool)> {
        let target = self.playlists.iter_mut().find(|list| list.id == list_id)?;
        let duplicated = target
            .tracks
            .iter()
            .any(|existing| same_track(existing, track));
        if !duplicated {
            target.push_at(track.clone(), added);
        }
        Some((target.name.clone(), duplicated))
    }

    /// 复制一份到别的歌单。当前歌单不动，所以播放队列也不用同步。
    pub(super) fn add_track_to_playlist(
        &mut self,
        index: usize,
        list_id: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(track) = self.active_tracks().get(index).cloned() else {
            return;
        };
        let added = self.playlists[self.active].added_at(index);
        let Some((name, duplicated)) = self.push_to_playlist(list_id, &track, added) else {
            return;
        };
        if duplicated {
            self.notice = Some((format!("「{name}」里已经有这首了"), Instant::now()));
            cx.notify();
            return;
        }
        self.save_library();
        self.notice = Some((format!("已添加到「{name}」"), Instant::now()));
        cx.notify();
    }

    /// 挪到别的歌单：目标先拿到这一首，再从当前歌单删掉。
    ///
    /// 播放不跟着中断：歌只是换了张歌单，正在响的这首让它播完。
    pub(super) fn move_track_to_playlist(
        &mut self,
        index: usize,
        list_id: u64,
        cx: &mut Context<Self>,
    ) {
        if self.playlists[self.active].id == list_id {
            return;
        }
        let Some(track) = self.active_tracks().get(index).cloned() else {
            return;
        };
        let added = self.playlists[self.active].added_at(index);
        let Some((name, duplicated)) = self.push_to_playlist(list_id, &track, added) else {
            return;
        };
        self.playlists[self.active].remove_at(index);
        self.refresh_view();
        self.save_library();
        let text = if duplicated {
            format!("已移到「{name}」；那边本来就有这首，没有重复添加")
        } else {
            format!("已移到「{name}」")
        };
        self.notice = Some((text, Instant::now()));
        cx.notify();
    }

    /// 把第 `from` 行搬到 `to` 的位置（拖动排序）。
    pub(super) fn move_track_to(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        self.playlists[self.active].move_track(from, to);
        self.refresh_view();
        self.save_library();
        cx.notify();
    }
}
