//! 同名素材的逐项挑选面板：一组文件名对应一组候选，每组只能选一个。
//!
//! 仿格式转换对话框的做法：正文交给一个实体渲染，确认时从实体里读选择结果。
//! 没选全就不关框，免得用户以为「点过应用就等于都指定了」。

use std::collections::BTreeMap;
use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use ngy_daw::project::RelinkChoice;

pub(super) struct RelinkPicker {
    groups: Vec<RelinkChoice>,
    /// 每组选中的候选项下标；`None` 表示还没挑。
    selected: Vec<Option<usize>>,
}

impl RelinkPicker {
    pub(super) fn new(groups: Vec<RelinkChoice>) -> Self {
        let selected = vec![None; groups.len()];
        Self { groups, selected }
    }

    /// 全挑完才返回可写进工程的选择；键用小写文件名，和内核索引一致。
    pub(super) fn choices(&self) -> Option<BTreeMap<String, PathBuf>> {
        if self.selected.iter().any(|choice| choice.is_none()) {
            return None;
        }
        Some(
            self.groups
                .iter()
                .zip(&self.selected)
                .map(|(group, chosen)| {
                    let path = group.candidates[chosen.expect("上面刚验过")].clone();
                    (group.file_name.to_lowercase(), path)
                })
                .collect(),
        )
    }
}

impl Render for RelinkPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .children(self.groups.iter().enumerate().map(|(group_index, group)| {
                let selected = self.selected[group_index];
                v_flex()
                    .gap_1()
                    .child(div().text_sm().child(format!("{}：", group.file_name)))
                    .child(
                        h_flex().gap_2().flex_wrap().children(
                            group
                                .candidates
                                .iter()
                                .enumerate()
                                .map(|(candidate_index, path)| {
                                    let id = format!("relink-pick-{group_index}-{candidate_index}");
                                    // 同名文件的区别在所在目录：chip 写父目录名，
                                    // 完整路径放下面的小字，免得按钮被长路径撑爆。
                                    let folder = path
                                        .parent()
                                        .and_then(|parent| parent.file_name())
                                        .map(|name| name.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| path.display().to_string());
                                    let label = format!("候选 {}：{}", candidate_index + 1, folder);
                                    chip(id, label, selected == Some(candidate_index)).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.selected[group_index] = Some(candidate_index);
                                            cx.notify();
                                        }),
                                    )
                                }),
                        ),
                    )
                    .child(
                        div().text_xs().child(
                            group
                                .candidates
                                .iter()
                                .map(|path| path.display().to_string())
                                .collect::<Vec<_>>()
                                .join("  |  "),
                        ),
                    )
            }))
    }
}

/// 单选 chip：选中的用主色，没选的描边。id 要稳，测试才能按它点。
fn chip(id: impl Into<SharedString>, label: impl Into<SharedString>, selected: bool) -> Button {
    Button::new(id.into())
        .small()
        .label(label)
        .when(selected, |button| {
            button.with_variant(ButtonVariant::Primary)
        })
        .when(!selected, |button| button.outline())
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;

    fn groups() -> Vec<RelinkChoice> {
        vec![RelinkChoice {
            file_name: "Kick.WAV".into(),
            candidates: vec![PathBuf::from("a/kick.wav"), PathBuf::from("b/kick.wav")],
        }]
    }

    #[test]
    fn choices_are_not_ready_until_every_group_has_a_pick() {
        let mut picker = RelinkPicker::new(groups());
        assert!(picker.choices().is_none(), "没选全不该放行");
        picker.selected[0] = Some(1);
        let choices = picker.choices().expect("选完就该有结果");
        assert_eq!(choices.get("kick.wav"), Some(&PathBuf::from("b/kick.wav")));
    }
}
