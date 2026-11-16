//! 歌单页：歌单信息头 + 曲目表格。
//!
//! 表格是「序号 / 歌曲名称 / 歌手 / 时长 / 添加时间」五列，后四列点表头排序；
//! 行使用 `uniform_list` 只构建视口内的部分，几万首时也只付出几十行的代价。
//!
//! 拆成三块：`head`（信息头与它下面那排工具）、`columns`（列宽与表头排序）、
//! `rows`（定高行与右键菜单）。列宽常量放在 `columns` 里，表头与行共用同一组，
//! 只改一处不会错位。

use gpui_kit::component::*;
use gpui_kit::*;

mod columns;
mod head;
mod rows;

use crate::ui::player_view::view::PlayerView;

impl PlayerView {
    pub(super) fn render_song_list(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_playlist_head(cx))
            .child(self.render_column_header(cx))
            .child(self.render_song_rows(cx))
            .into_any_element()
    }
}
