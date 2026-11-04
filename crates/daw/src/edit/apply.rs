//! 把操作列表合成「片段由哪几段素材 / 静音拼成」，再按这张表取样。
//!
//! 全是纯函数：不碰文件、不碰解码器。混音器只在第一次遇到带编辑的片段时
//! 把素材解成一段 PCM，之后按表拼一次，实时与离线走的是同一个结果。

use crate::time::Frames;

use super::operation::EditOperation;

/// 允许缓存的素材上限（秒）。
///
/// 反转、删除都要随机访问，只能整段解进内存；不设上限的话一个两小时的素材
/// 能吃满内存。超限由 `validate` 与混音器各挡一次，返回中文提示，不静默截断。
pub const MAX_EDIT_SECONDS: u32 = 60;

/// 按工程采样率换算成帧上限。
pub fn max_source_frames(rate: u32) -> Frames {
    u64::from(rate.max(1)) * u64::from(MAX_EDIT_SECONDS)
}

/// 结果里的一段。`Silence.at` 记的是插入点在**原始素材坐标**里的位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    Source { from: Frames, length: Frames },
    Silence { at: Frames, length: Frames },
}

impl Piece {
    fn length(self) -> Frames {
        match self {
            Self::Source { length, .. } | Self::Silence { length, .. } => length,
        }
    }

    /// 在原始素材坐标里的起点，用来决定新插入的静音排在哪一段之间。
    fn coordinate(self) -> Frames {
        match self {
            Self::Source { from, .. } => from,
            Self::Silence { at, .. } => at,
        }
    }
}

fn initial(source_len: Frames) -> Vec<Piece> {
    vec![Piece::Source {
        from: 0,
        length: source_len,
    }]
}

/// 相邻且素材坐标连续的 Source 段并成一段，零长段丢掉。
///
/// 每次操作之后都归一一次：`selection_to_source` 才能靠「段数最少」判断
/// 选区是不是跨过了删除点，而不用去猜历史的中间状态。
fn coalesce(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        if piece.length() == 0 {
            continue;
        }
        let merged = match (out.last_mut(), piece) {
            (
                Some(Piece::Source { from, length }),
                Piece::Source {
                    from: next_from,
                    length: next_length,
                },
            ) if from.saturating_add(*length) == next_from => {
                *length += next_length;
                true
            }
            _ => false,
        };
        if !merged {
            out.push(piece);
        }
    }
    out
}

/// 只保留 `[start, end)` 里的素材。
fn keep_range(pieces: &[Piece], start: Frames, end: Frames) -> Vec<Piece> {
    let mut out = Vec::with_capacity(pieces.len());
    for &piece in pieces {
        match piece {
            Piece::Source { from, length } => {
                let piece_end = from.saturating_add(length);
                let s = from.max(start);
                let e = piece_end.min(end);
                if s < e {
                    out.push(Piece::Source {
                        from: s,
                        length: e - s,
                    });
                }
            }
            // 静音是「新素材」，有没有被剪掉只看它的插入点还在不在。
            Piece::Silence { at, .. } if at >= start && at < end => out.push(piece),
            Piece::Silence { .. } => {}
        }
    }
    out
}

/// 去掉 `[start, end)` 里的素材；落在里面的静音段也一起去掉。
fn remove_range(pieces: &[Piece], start: Frames, end: Frames) -> Vec<Piece> {
    let mut out = Vec::with_capacity(pieces.len());
    for &piece in pieces {
        match piece {
            Piece::Source { from, length } => {
                let piece_end = from.saturating_add(length);
                let left_end = piece_end.min(start);
                if from < left_end {
                    out.push(Piece::Source {
                        from,
                        length: left_end - from,
                    });
                }
                let right_start = from.max(end);
                if right_start < piece_end {
                    out.push(Piece::Source {
                        from: right_start,
                        length: piece_end - right_start,
                    });
                }
            }
            Piece::Silence { at, .. } if at >= start && at < end => {}
            Piece::Silence { .. } => out.push(piece),
        }
    }
    out
}

/// 在原始素材第 `at` 帧处插入一段静音。
///
/// `at` 落在某段素材里就把那段拆开；落在已经删掉的空隙里，就按素材坐标
/// 插到两段之间。插入点超出末尾时挂到最后。
fn insert_silence(pieces: &[Piece], at: Frames, length: Frames) -> Vec<Piece> {
    if length == 0 {
        return pieces.to_vec();
    }
    let silence = Piece::Silence { at, length };
    let mut out = Vec::with_capacity(pieces.len() + 2);
    let mut inserted = false;
    for &piece in pieces {
        if !inserted && piece.coordinate() > at {
            out.push(silence);
            inserted = true;
        }
        match piece {
            Piece::Source { from, length: len }
                if !inserted && at >= from && at < from.saturating_add(len) =>
            {
                let piece_end = from.saturating_add(len);
                if at > from {
                    out.push(Piece::Source {
                        from,
                        length: at - from,
                    });
                }
                out.push(silence);
                if at < piece_end {
                    out.push(Piece::Source {
                        from: at,
                        length: piece_end - at,
                    });
                }
                inserted = true;
            }
            _ => out.push(piece),
        }
    }
    if !inserted {
        out.push(silence);
    }
    out
}

/// 按操作顺序合成最终的片段构成。`source_len` 是**原始**素材长度（编辑前）。
pub(super) fn pieces(edits: &[EditOperation], source_len: Frames) -> Vec<Piece> {
    let mut list = initial(source_len);
    for &operation in edits {
        list = match operation {
            EditOperation::Trim { start, end } => keep_range(&list, start, end),
            EditOperation::Delete { start, end } => remove_range(&list, start, end),
            EditOperation::InsertSilence { at, length } => insert_silence(&list, at, length),
        };
        list = coalesce(list);
    }
    list
}

/// 编辑之后片段在时间线上的长度。
pub fn logical_length(edits: &[EditOperation], source_len: Frames) -> Frames {
    pieces(edits, source_len)
        .iter()
        .map(|piece| piece.length())
        .sum()
}

/// 按映射表把源 PCM（2 声道交错）拼成编辑后的 PCM。
///
/// `source` 不足 `source_len` 的部分按静音补齐：素材被截短时不该读到别的
/// 片段的数据，也不能 panic。
pub fn apply(edits: &[EditOperation], source: &[f32], source_len: Frames) -> Vec<f32> {
    let list = pieces(edits, source_len);
    let total: usize = list.iter().map(|piece| piece.length() as usize).sum();
    let mut out = Vec::with_capacity(total.saturating_mul(2));
    for piece in list {
        let begin = out.len();
        if let Piece::Source { from, length } = piece {
            let from = (from as usize).saturating_mul(2);
            let to = from
                .saturating_add((length as usize).saturating_mul(2))
                .min(source.len());
            // 素材短于工程里记的长度时，能取多少取多少，剩下由 resize 补零。
            if from <= to
                && let Some(part) = source.get(from..to)
            {
                out.extend_from_slice(part);
            }
        }
        out.resize(begin + (piece.length() as usize).saturating_mul(2), 0.0);
    }
    out
}

/// 加载工程时的合法性检查：坐标不能反、素材不能越界、不能编辑成空片段。
pub fn validate(edits: &[EditOperation], source_len: Frames) -> Result<(), String> {
    for operation in edits {
        match *operation {
            EditOperation::Trim { start, end } | EditOperation::Delete { start, end } => {
                if start >= end {
                    return Err(format!("区间 {start}–{end} 的起点不在终点之前"));
                }
                if end > source_len {
                    return Err(format!(
                        "区间终点 {end} 超出素材长度 {source_len}（先在时间线上切分片段）"
                    ));
                }
            }
            EditOperation::InsertSilence { at, length } => {
                if at > source_len {
                    return Err(format!("插入点 {at} 超出素材长度 {source_len}"));
                }
                if length == 0 {
                    return Err("插入静音的长度不能是 0".into());
                }
            }
        }
    }
    if !edits.is_empty() && logical_length(edits, source_len) == 0 {
        return Err("这些操作会把片段编辑成空片段".into());
    }
    Ok(())
}

/// 时间线上某一帧对应的「插入点」原始素材坐标。
///
/// 落在素材里就取那一帧；落在插入的静音里取插入时的素材坐标；超出片段末尾
/// 则夹到末尾。给「在播放头插入静音」用：它需要一个素材坐标，但播放头有
/// 可能正好停在静音上。
pub fn insertion_point(edits: &[EditOperation], source_len: Frames, frame: Frames) -> Frames {
    let mut output_at: Frames = 0;
    for piece in pieces(edits, source_len) {
        let piece_end = output_at.saturating_add(piece.length());
        if frame < piece_end {
            return match piece {
                Piece::Source { from, .. } => from.saturating_add(frame - output_at),
                Piece::Silence { at, .. } => at,
            };
        }
        output_at = piece_end;
    }
    source_len
}

/// 把「编辑后时间线」上的一段选区映射回原始素材区间。
///
/// 选区跨过插入的静音、或跨过删除点（素材不连续）时返回 `None`：这时候
/// 一刀切地映射到素材会删掉用户没选的东西，界面应该让他把选区缩小。
pub fn selection_to_source(
    edits: &[EditOperation],
    source_len: Frames,
    start: Frames,
    end: Frames,
) -> Option<(Frames, Frames)> {
    if start >= end {
        return None;
    }
    let mut output_at: Frames = 0;
    let mut first: Option<Frames> = None;
    let mut last: Frames = 0;
    let mut expected: Option<Frames> = None;
    for piece in pieces(edits, source_len) {
        let piece_end = output_at.saturating_add(piece.length());
        if piece_end > start && output_at < end {
            let s = output_at.max(start);
            let e = piece_end.min(end);
            match piece {
                Piece::Silence { .. } => return None,
                Piece::Source { from, .. } => {
                    let piece_first = from.saturating_add(s - output_at);
                    let piece_last = from.saturating_add(e - output_at);
                    if expected.is_some_and(|value| value != piece_first) {
                        return None;
                    }
                    first.get_or_insert(piece_first);
                    last = piece_last;
                    expected = Some(piece_last);
                }
            }
        }
        output_at = piece_end;
    }
    first.map(|value| (value, last))
}
