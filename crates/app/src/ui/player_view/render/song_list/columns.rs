//! 列宽与表头：序号列不参与排序，其余四列点一下就按那一列排。
//!
//! 列宽常量放在这里，表头和行都引同一组——分头写死两套迟早错位。

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui::player_view::queue::SortKey;
use crate::ui::player_view::view::PlayerView;

/// 各列宽度。表头与行共用同一组常量，只改一处不会错位。
pub(super) const COL_INDEX: f32 = 44.0;
pub(super) const COL_ARTIST: f32 = 180.0;
pub(super) const COL_DURATION: f32 = 80.0;
pub(super) const COL_ADDED: f32 = 130.0;

impl PlayerView {
    /// 表头。序号列不参与排序，其余四列点一下就按那一列排。
    pub(super) fn render_column_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted_foreground = theme.muted_foreground;

        let mut row = h_flex()
            .flex_none()
            .h(px(34.0))
            .px_6()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(border)
            .text_xs()
            .text_color(muted_foreground)
            .child(div().w(px(COL_INDEX)).child("#"));
        for column in SortKey::COLUMNS {
            let width = match column {
                SortKey::Title => None,
                SortKey::Artist => Some(COL_ARTIST),
                SortKey::Duration => Some(COL_DURATION),
                SortKey::Added => Some(COL_ADDED),
                // `COLUMNS` 里没有这一项，分支只为让 match 穷尽。
                SortKey::Manual => None,
            };
            row = row.child(self.render_header_cell(column, width, cx));
        }
        row.into_any_element()
    }

    fn render_header_cell(
        &self,
        column: SortKey,
        width: Option<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let primary = theme.primary;
        let foreground = theme.foreground;
        let active = self.sort == column;
        // 升序 / 降序用文字箭头表示：图标集里没有专用的排序箭头，而箭头本身
        // 就是最直接的提示，不需要额外的悬停解释。
        let arrow = match (active, self.sort_desc) {
            (true, true) => " ↓",
            (true, false) => " ↑",
            _ => "",
        };
        let cell = h_flex()
            .id(format!("sort:{}", column.slug()))
            .test_support()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .when(active, |this| this.text_color(primary))
            .hover(|this| this.text_color(foreground))
            .on_click(cx.listener(move |this, _, _, cx| this.sort_by_column(column, cx)))
            .child(
                div()
                    .truncate()
                    .child(format!("{}{arrow}", column.column())),
            );
        match width {
            Some(width) => cell.w(px(width)).flex_none().into_any_element(),
            None => cell.flex_1().min_w_0().into_any_element(),
        }
    }
}
