//! 频谱编辑层：一段重建出来的立体声 PCM，按帧号贴在原曲上。
//!
//! 编辑是非破坏性的：源文件不动，重建结果只活在内存里，播放和导出时按帧号
//! 贴回去。这样同一段可以反复改、可以随时丢掉，也不用生成中间文件。
//!
//! 帧号的原点是**曲目时间窗内的第 0 个样本**（CUE 分轨也一样）。导出时
//! 解码起点可能落在窗口中间，所以要先把起点换算成帧偏移再贴。

use std::time::Duration;

/// 一次重建的结果：从 `start` 帧开始的交错立体声。
#[derive(Clone, Debug, PartialEq)]
pub struct SpectralEdit {
    pub start: u64,
    /// 插入顺序。撤销要认「最后一次动手」，不能靠时间位置猜。
    pub order: u64,
    pub samples: Vec<f32>,
}

impl SpectralEdit {
    pub fn new(start: u64, samples: Vec<f32>) -> Self {
        Self {
            start,
            order: 0,
            samples,
        }
    }

    pub fn frames(&self) -> u64 {
        (self.samples.len() / 2) as u64
    }

    pub fn end(&self) -> u64 {
        self.start + self.frames()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// 一条曲目上的全部频谱编辑。
///
/// 编辑之间不重叠：新的一笔盖住旧的那段时，旧的被裁掉。否则两段重建会互相
/// 覆盖，导出结果取决于遍历顺序，这种不确定性最难查。
#[derive(Clone, Debug, Default)]
pub struct EditSet {
    /// 帧号原点在文件里的绝对时间（曲目时间窗的起点）。
    origin: f64,
    rate: u32,
    edits: Vec<SpectralEdit>,
    /// 下一段的插入序号，只增不减。
    next_order: u64,
}

impl EditSet {
    pub fn new(origin: Duration, rate: u32) -> Self {
        Self {
            origin: origin.as_secs_f64(),
            rate: rate.max(1),
            edits: Vec::new(),
            next_order: 0,
        }
    }

    pub fn origin(&self) -> f64 {
        self.origin
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }

    pub fn len(&self) -> usize {
        self.edits.len()
    }

    pub fn edits(&self) -> &[SpectralEdit] {
        &self.edits
    }

    /// 一片音频的解码起点 → 编辑帧号偏移。
    pub fn shift(&self, decode_start: Duration) -> i64 {
        ((decode_start.as_secs_f64() - self.origin) * self.rate as f64).round() as i64
    }

    pub fn clear(&mut self) {
        self.edits.clear();
    }

    /// 插入一段重建结果，重叠的旧编辑被裁掉。
    pub fn insert(&mut self, edit: SpectralEdit) {
        if edit.is_empty() {
            return;
        }
        let mut edit = edit;
        edit.order = self.next_order;
        self.next_order += 1;
        self.place(edit);
    }

    /// 把一段按**原序号**放回去（重做用）。
    ///
    /// 序号跟着编辑走，重做之后撤销栈里的那一步仍然指得准。
    pub fn restore(&mut self, edit: SpectralEdit) {
        if edit.is_empty() {
            return;
        }
        self.next_order = self.next_order.max(edit.order + 1);
        self.place(edit);
    }

    fn place(&mut self, edit: SpectralEdit) {
        let (start, end) = (edit.start, edit.end());
        let mut kept = Vec::with_capacity(self.edits.len() + 1);

        for old in self.edits.drain(..) {
            let (old_start, old_end) = (old.start, old.end());
            if old_end <= start || old_start >= end {
                kept.push(old);
                continue;
            }
            // 左边剩下的一截。
            if old_start < start {
                let frames = ((start - old_start) * 2) as usize;
                kept.push(SpectralEdit {
                    start: old_start,
                    order: old.order,
                    samples: old.samples[..frames.min(old.samples.len())].to_vec(),
                });
            }
            // 右边剩下的一截。
            if old_end > end {
                let skip = ((end - old.start) * 2) as usize;
                if skip < old.samples.len() {
                    kept.push(SpectralEdit {
                        start: end,
                        order: old.order,
                        samples: old.samples[skip..].to_vec(),
                    });
                }
            }
        }

        kept.push(edit);
        kept.sort_by_key(|edit| edit.start);
        self.edits = kept;
    }

    /// 撤销最后一次插入的修复。返回值让调用方知道该重算哪一段。
    pub fn pop_last(&mut self) -> Option<SpectralEdit> {
        let order = self.edits.iter().map(|edit| edit.order).max()?;
        self.remove_order(order)
    }

    /// 按插入序号摘掉一处。返回值让调用方知道该重算哪一段。
    ///
    /// 序号不和位置绑定：`insert` 会把重叠的旧编辑裁成两截，但序号跟着旧的那段走，
    /// 所以「撤销我三分钟前修的那一处」始终指得准。
    pub fn remove_order(&mut self, order: u64) -> Option<SpectralEdit> {
        let index = self.edits.iter().position(|edit| edit.order == order)?;
        Some(self.edits.remove(index))
    }

    /// 把编辑贴到一块从 `frame` 帧开始的交错样本上（帧号已经含 `shift`）。
    pub fn apply(&self, frame: i64, chunk: &mut [f32]) {
        if self.edits.is_empty() {
            return;
        }
        let frames = (chunk.len() / 2) as i64;
        for edit in &self.edits {
            let start = edit.start as i64;
            let end = edit.end() as i64;
            let from = start.max(frame);
            let to = end.min(frame + frames);
            if from >= to {
                continue;
            }
            let source = ((from - start) * 2) as usize;
            let destination = ((from - frame) * 2) as usize;
            let count = ((to - from) * 2) as usize;
            if source + count <= edit.samples.len() && destination + count <= chunk.len() {
                chunk[destination..destination + count]
                    .copy_from_slice(&edit.samples[source..source + count]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(start: u64, frames: u64, value: f32) -> SpectralEdit {
        SpectralEdit::new(start, vec![value; frames as usize * 2])
    }

    #[test]
    fn edits_apply_at_the_right_offset() {
        let mut set = EditSet::new(Duration::ZERO, 48_000);
        set.insert(edit(10, 2, 1.0));

        let mut chunk = vec![0.0; 8 * 2];
        set.apply(8, &mut chunk);
        // 帧 10、11 落在块的 2、3 号位置。
        assert_eq!(&chunk[4..8], &[1.0, 1.0, 1.0, 1.0]);
        assert_eq!(&chunk[0..4], &[0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_new_edit_covers_the_old_one() {
        let mut set = EditSet::new(Duration::ZERO, 48_000);
        set.insert(edit(10, 10, 1.0));
        set.insert(edit(14, 4, 2.0));
        assert_eq!(set.len(), 3);

        let mut chunk = vec![0.0; 30 * 2];
        set.apply(0, &mut chunk);
        let left: Vec<f32> = chunk.to_vec();
        // 帧 10..14 旧的、14..18 新的、18..20 旧的。
        assert_eq!(left[10 * 2], 1.0);
        assert_eq!(left[14 * 2], 2.0);
        assert_eq!(left[18 * 2], 1.0);
        assert_eq!(left[20 * 2], 0.0);
    }

    #[test]
    fn shift_accounts_for_the_decode_start() {
        let set = EditSet::new(Duration::from_secs(3), 48_000);
        // 从 4 s 开始解码：编辑帧号要往前推 1 s。
        assert_eq!(set.shift(Duration::from_secs(4)), 48_000);
        assert_eq!(set.shift(Duration::from_secs(3)), 0);
        assert_eq!(set.shift(Duration::from_millis(2500)), -24_000);
    }

    #[test]
    fn restore_puts_an_edit_back_with_its_own_order() {
        let mut set = EditSet::new(Duration::ZERO, 48_000);
        set.insert(edit(10, 4, 1.0));
        set.insert(edit(50, 4, 2.0));
        let removed = set.remove_order(0).expect("摘得掉");
        assert_eq!(set.len(), 1);

        // 重做：放回去还是 0 号，撤销栈里的那一步不会指丢。
        set.restore(removed);
        assert_eq!(set.len(), 2);
        assert_eq!(set.edits()[0].order, 0);
        assert_eq!(set.edits()[0].start, 10);

        // 之后再插入的新编辑序号要继续往后走，不能撞回 0 / 1。
        set.insert(edit(90, 4, 3.0));
        assert_eq!(set.edits()[2].order, 2);
    }

    #[test]
    fn remove_order_can_take_anything_not_just_the_last() {
        let mut set = EditSet::new(Duration::ZERO, 48_000);
        set.insert(edit(10, 4, 1.0));
        set.insert(edit(50, 4, 2.0));
        set.insert(edit(90, 4, 3.0));

        // 中间那一处（时间序第二段，插入序也是第二）。
        let removed = set.remove_order(1).expect("按序号摘得掉");
        assert_eq!(removed.start, 50);
        assert_eq!(set.len(), 2);
        assert_eq!(set.edits()[0].start, 10);
        assert_eq!(set.edits()[1].start, 90);

        // 摘过的序号不再存在，再摘是 None，不会误伤别的。
        assert!(set.remove_order(1).is_none());
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn pop_last_takes_the_newest_insert_not_the_latest_in_time() {
        let mut set = EditSet::new(Duration::ZERO, 48_000);
        set.insert(edit(50, 4, 1.0));
        // 时间更早，但后插入：撤销应该撤它。
        set.insert(edit(10, 4, 2.0));

        let removed = set.pop_last().expect("有东西可撤");
        assert_eq!(removed.start, 10);
        assert_eq!(set.len(), 1);
        assert_eq!(set.edits()[0].start, 50);
        assert!(set.pop_last().is_some());
        assert!(set.pop_last().is_none(), "撤完了要返回 None");
    }

    #[test]
    fn overlapping_parts_are_trimmed_not_duplicated() {
        let mut set = EditSet::new(Duration::ZERO, 48_000);
        set.insert(edit(0, 100, 1.0));
        set.insert(edit(40, 20, 2.0));
        for pair in set.edits().windows(2) {
            assert!(pair[0].end() <= pair[1].start, "编辑仍然重叠");
        }
        assert_eq!(set.edits()[0].frames(), 40);
        assert_eq!(set.edits()[1].frames(), 20);
        assert_eq!(set.edits()[2].frames(), 40);
    }
}
