//! 歌单模型：一张张歌单、曲目表的排序 / 循环方式，以及「哪些曲目算同一首」。
//!
//! 歌单只是曲库。真正送去引擎的那一份叫「播放列表」，见 `playqueue.rs`。

use std::cmp::Ordering;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use gpui_kit::Context;
use gpui_kit::assets::IconName;

use ngy_audio_engine::meta::TrackMeta;
use ngy_audio_engine::{QueueMode, Repeat};

use super::view::PlayerView;

/// 一张歌单。
///
/// `id` 只做内部标识：异步探测标签回来时要靠它找回「当初加入的那个歌单」，
/// 用户中途切换 / 删除歌单时不会把标签写到别的歌单里。
pub(super) struct Playlist {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) tracks: Vec<Arc<TrackMeta>>,
    /// 与 `tracks` 一一对应：每首曲目进入这张歌单的时刻。
    ///
    /// 记在歌单上而不是 `TrackMeta` 里：同一份文件可以在两张歌单里、加入时间
    /// 各不相同，而 `crates/audio` 是引擎层，不该认识「歌单」这个概念。
    /// 旧库文件没有这项记录，对应位置是 `None`，显示时退回文件修改时间。
    pub(super) added: Vec<Option<SystemTime>>,
    /// 「外部打开」：由双击 / 命令行交进来，进程退出即丢，不写进库文件。
    pub(super) transient: bool,
}

impl Playlist {
    pub(super) fn new(id: u64, name: String, transient: bool) -> Self {
        Self {
            id,
            name,
            tracks: Vec::new(),
            added: Vec::new(),
            transient,
        }
    }

    /// 追加一首，加入时刻记为现在。
    pub(super) fn push_now(&mut self, track: Arc<TrackMeta>) {
        self.push_at(track, Some(SystemTime::now()));
    }

    /// 追加一首，并保留它原来的加入时刻（歌单之间移动曲目时用）。
    pub(super) fn push_at(&mut self, track: Arc<TrackMeta>, added: Option<SystemTime>) {
        // 记录比曲目短时先补齐：宁可把老曲目当成「刚加入」，也不能让时间串位。
        self.pad_added();
        self.tracks.push(track);
        self.added.push(added);
    }

    pub(super) fn remove_at(&mut self, index: usize) -> Option<Arc<TrackMeta>> {
        if index >= self.tracks.len() {
            return None;
        }
        if index < self.added.len() {
            self.added.remove(index);
        }
        Some(self.tracks.remove(index))
    }

    /// 按条件筛掉曲目；加入时间跟着一起走。
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&Arc<TrackMeta>) -> bool) {
        self.pad_added();
        let tracks = std::mem::take(&mut self.tracks);
        let mut added = std::mem::take(&mut self.added).into_iter();
        for track in tracks {
            let stamp = added.next().flatten();
            if keep(&track) {
                self.tracks.push(track);
                self.added.push(stamp);
            }
        }
    }

    /// 拖动换序：曲目和它的加入时间一起挪。
    pub(super) fn move_track(&mut self, from: usize, to: usize) {
        if from >= self.tracks.len() || to >= self.tracks.len() || from == to {
            return;
        }
        self.pad_added();
        let track = self.tracks.remove(from);
        self.tracks.insert(to, track);
        let stamp = self.added.remove(from);
        self.added.insert(to, stamp);
    }

    /// 第 `index` 首的加入时间。没有记录（旧库文件）时退回文件修改时间。
    pub(super) fn added_at(&self, index: usize) -> Option<SystemTime> {
        self.added
            .get(index)
            .copied()
            .flatten()
            .or_else(|| self.tracks.get(index)?.modified)
    }

    /// 让 `added` 与 `tracks` 等长。构造路径可能只填了曲目（旧库文件、测试），
    /// 一旦按下标改列表就必须先补齐，否则时间会整体错位。
    fn pad_added(&mut self) {
        while self.added.len() < self.tracks.len() {
            self.added.push(None);
        }
    }
}

/// 播放方式：随机 / 列表循环 / 单曲循环 / 顺序播放。
///
/// 四种是互斥的，用一个按钮循环切换。随机当然也可以和单曲循环组合，
/// 但那样用户要按两次才说得清「现在到底是哪种」，四态更贴近实际用法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlayMode {
    Shuffle,
    All,
    One,
    Off,
}

impl PlayMode {
    /// 点一下切到下一个：随机 → 列表循环 → 单曲循环 → 顺序播放 → 随机。
    pub(super) fn next(self) -> Self {
        match self {
            PlayMode::Shuffle => PlayMode::All,
            PlayMode::All => PlayMode::One,
            PlayMode::One => PlayMode::Off,
            PlayMode::Off => PlayMode::Shuffle,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            PlayMode::Shuffle => "随机播放",
            PlayMode::All => "列表循环",
            PlayMode::One => "单曲循环",
            PlayMode::Off => "顺序播放",
        }
    }

    /// 四种模式必须用不同图标，否则用户看不出当前处于哪种状态。
    pub(super) fn icon(self) -> IconName {
        match self {
            PlayMode::Shuffle => IconName::Shuffle,
            PlayMode::All => IconName::Repeat,
            // 顺序播放放到列表末尾就停，用带斜杠的循环图标表示「不循环」。
            PlayMode::Off => IconName::RepeatOff,
            PlayMode::One => IconName::Repeat1,
        }
    }

    /// 翻成引擎认识的两维状态。随机固定配列表循环：随机模式下播完一轮就该重新洗牌。
    pub(super) fn queue(self) -> QueueMode {
        let repeat = match self {
            PlayMode::Shuffle | PlayMode::All => Repeat::All,
            PlayMode::One => Repeat::One,
            PlayMode::Off => Repeat::Off,
        };
        QueueMode {
            repeat,
            shuffle: self == PlayMode::Shuffle,
        }
    }
}

/// 曲目表的排序方式。`Manual` 是用户拖出来的顺序，也是表头没被点过时的默认值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SortKey {
    Manual,
    Title,
    Artist,
    Duration,
    Added,
}

impl SortKey {
    /// 表头列（顺序即表格里的列顺序）。序号列不参与排序，所以不在这里。
    pub(super) const COLUMNS: [SortKey; 4] = [
        SortKey::Title,
        SortKey::Artist,
        SortKey::Duration,
        SortKey::Added,
    ];

    /// 列名。同一个名字也用在「点这列排序」的提示里。
    pub(super) fn column(self) -> &'static str {
        match self {
            SortKey::Manual => "默认",
            SortKey::Title => "歌曲名称",
            SortKey::Artist => "歌手",
            SortKey::Duration => "时长",
            SortKey::Added => "添加时间",
        }
    }

    /// 表头元素 id 的后缀：测试与主题样式都靠它认出是哪一列。
    pub(super) fn slug(self) -> &'static str {
        match self {
            SortKey::Manual => "manual",
            SortKey::Title => "title",
            SortKey::Artist => "artist",
            SortKey::Duration => "duration",
            SortKey::Added => "added",
        }
    }

    /// 点击表头：点的是当前列就翻转方向，换一列就从这列的习惯方向开始。
    ///
    /// 时长和添加时间习惯上「大的在前」（新的、长的先看到），其余按升序。
    pub(super) fn toggled(self, current: SortKey, desc: bool) -> (SortKey, bool) {
        if self == current {
            (self, !desc)
        } else {
            (self, matches!(self, SortKey::Duration | SortKey::Added))
        }
    }
}

/// 判断「同一个文件」用的键：先规范化掉 `.` / `..` 与大小写盘符的差异，
/// Windows 上再统一小写。规范化失败（文件刚被删）就退回原始路径。
pub(super) fn path_key(path: &Path) -> String {
    let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let key = full.to_string_lossy().into_owned();
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

/// 曲目的去重键：路径 + 时间窗。分轨曲目共用同一个文件，只比路径会把整张碟当重复。
pub(super) fn track_key(track: &TrackMeta) -> String {
    match track.window {
        Some(window) => format!(
            "{}\u{1}{}\u{1}{}",
            path_key(&track.path),
            window.start.as_millis(),
            window.end.as_millis()
        ),
        None => path_key(&track.path),
    }
}

/// 列表内搜索的匹配规则：标题 / 艺人 / 专辑任一命中即可（不区分大小写）。
///
/// `needle` 由调用方转成小写；空关键字直接放行，留空就是「不过滤」。
pub(super) fn track_matches(track: &TrackMeta, needle: &str) -> bool {
    needle.is_empty()
        || track.title.to_lowercase().contains(needle)
        || track.artist.to_lowercase().contains(needle)
        || track.album.to_lowercase().contains(needle)
}

/// 可缺失排序键的比较：没有值的一律排最后，方向只影响有值的相对顺序。
///
/// 直接用 `Option` 的比较会让「读不到时间」的曲目在升序时抢到最前面，
/// 看起来像坏数据插在列表头上。
fn order_optional<T: Ord>(left: Option<T>, right: Option<T>, desc: bool) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => {
            let order = left.cmp(&right);
            if desc { order.reverse() } else { order }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

impl PlayerView {
    /// 点表头排序。排序方式一变，可见行也要跟着重算。
    pub(super) fn sort_by_column(&mut self, key: SortKey, cx: &mut Context<Self>) {
        let (sort, desc) = key.toggled(self.sort, self.sort_desc);
        self.sort = sort;
        self.sort_desc = desc;
        // 批量选择存的是真实下标，排序后还指得准，但用户的选择语境变了：
        // 干脆退出多选，避免「不知道自己在选哪几首」。
        self.batch = None;
        self.refresh_view();
        cx.notify();
    }

    /// 重算可见行。歌单增删、标签回填、排序方式或搜索关键字变化之后都要调一次。
    ///
    /// `view` 存的是 `tracks` 的下标：**行号（可见位置）和真实下标从此是两回事**，
    /// 渲染用行号，增删改重排用真实下标。
    ///
    /// 注意这里**不再**顺手改引擎的队列：歌单是曲库，播放列表是另一份东西，
    /// 翻歌单不该把正在听的队列换掉。
    pub(super) fn refresh_view(&mut self) {
        self.view = self.compute_view(true);
    }

    /// 全部曲目的显示顺序：排序生效、搜索不生效。
    ///
    /// 「播放全部」用它——用户说的是这张歌单的全部曲子，不是「搜索剩下的那几首」。
    pub(super) fn all_indices(&self) -> Vec<usize> {
        self.compute_view(false)
    }

    /// 按下标取曲目，越界的跳过。
    pub(super) fn tracks_at(&self, indices: &[usize]) -> Vec<Arc<TrackMeta>> {
        let tracks = self.active_tracks();
        indices
            .iter()
            .filter_map(|index| tracks.get(*index))
            .cloned()
            .collect()
    }

    /// 过滤 + 排序的结果。单独拆出来是因为它只读状态，
    /// 算完再一次性赋给 `view`，避免借着一份歌单的同时又要改 `self`。
    fn compute_view(&self, filtered: bool) -> Vec<usize> {
        let desc = self.sort_desc;
        let Some(playlist) = self.playlists.get(self.active) else {
            return Vec::new();
        };
        let tracks = &playlist.tracks;
        let needle = if filtered {
            self.query.trim().to_lowercase()
        } else {
            String::new()
        };
        let mut view: Vec<usize> = (0..tracks.len())
            .filter(|index| track_matches(&tracks[*index], &needle))
            .collect();
        let added = |index: usize| playlist.added_at(index);
        match self.sort {
            SortKey::Manual => {}
            SortKey::Title => view.sort_by(|a, b| {
                let order = tracks[*a]
                    .title
                    .to_lowercase()
                    .cmp(&tracks[*b].title.to_lowercase());
                if desc { order.reverse() } else { order }
            }),
            SortKey::Artist => view.sort_by(|a, b| {
                let key = |index: usize| {
                    let track = &tracks[index];
                    (
                        track.artist.to_lowercase(),
                        track.album.to_lowercase(),
                        track.title.to_lowercase(),
                    )
                };
                let order = key(*a).cmp(&key(*b));
                if desc { order.reverse() } else { order }
            }),
            SortKey::Duration => {
                view.sort_by(|a, b| order_optional(tracks[*a].duration, tracks[*b].duration, desc))
            }
            // 添加时间：默认新的在前，和「刚拖进来的看得到」一致。
            SortKey::Added => {
                view.sort_by(|a, b| order_optional(added(*a), added(*b), desc));
            }
        }
        view
    }

    /// 按显示顺序取出可见曲目。
    ///
    /// 播放走的是独立的那条播放列表，视图层不再需要这个投影；
    /// 留着给测试断言排序 / 过滤的结果。
    #[cfg(test)]
    pub(super) fn visible_tracks(&self) -> Vec<Arc<TrackMeta>> {
        let tracks = self.active_tracks();
        self.view
            .iter()
            .filter_map(|index| tracks.get(*index))
            .cloned()
            .collect()
    }

    pub(super) fn mode(&self) -> QueueMode {
        self.play_mode.queue()
    }
}
