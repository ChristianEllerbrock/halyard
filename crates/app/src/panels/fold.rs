//! The clickable line over a folded section (Inspector, Project settings).

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable as _, Theme};
use gpui_kit::gpui::{
    Div, InteractiveElement as _, ParentElement as _, SharedString, Stateful, Styled as _, div,
};

pub fn fold_header(
    id: &'static str,
    label: impl Into<SharedString>,
    open: bool,
    theme: &Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .text_sm()
        .cursor_pointer()
        .child(
            Icon::new(if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .xsmall()
            .text_color(theme.muted_foreground),
        )
        .child(label.into())
}
