//! The look both settings views share (Project settings and the Settings dialog): a centered
//! page, sections with a title over a card, and rows in a card with the label and its
//! explanation on the left and the control on the right. See "Visual conventions" in
//! `docs/ui-design.md`.

use crate::zoom::zpx;
use gpui_kit::component::Theme;
use gpui_kit::gpui::{
    Div, ElementId, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, div,
};

/// The scrolling area of a page; its one child is a [`column`].
pub fn page(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
}

/// The centered column of a page: its title and sections.
pub fn column() -> Div {
    div()
        .w_full()
        .max_w(zpx(720.))
        .flex_none()
        .p(zpx(24.))
        .flex()
        .flex_col()
        .gap(zpx(28.))
        .text_sm()
}

/// The page's title, with an optional muted line below it.
pub fn title(text: impl Into<SharedString>, about: Option<SharedString>, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(zpx(2.))
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(text.into()),
        )
        .children(about.map(|a| div().text_color(theme.muted_foreground).child(a)))
}

/// A section: its title, an optional one-line description, and its card.
pub fn section(
    title: impl Into<SharedString>,
    about: Option<&'static str>,
    card: impl IntoElement,
    theme: &Theme,
) -> Div {
    let heading = div()
        .flex()
        .flex_col()
        .gap(zpx(2.))
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(title.into()),
        )
        .children(about.map(|a| div().text_xs().text_color(theme.muted_foreground).child(a)));
    div()
        .flex()
        .flex_col()
        .gap(zpx(8.))
        .child(heading)
        .child(card)
}

/// A card of rows, with a divider between them.
pub fn card(rows: impl IntoIterator<Item = Div>, theme: &Theme) -> Div {
    let rows = rows.into_iter().enumerate().map(|(ix, row)| {
        if ix == 0 {
            row
        } else {
            row.border_t_1().border_color(theme.border)
        }
    });
    div()
        .flex()
        .flex_col()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .children(rows)
}

/// A row of a card with its content one below the other: a wide control under its label.
pub fn block() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .min_w_0()
        .px(zpx(14.))
        .py(zpx(12.))
}

/// A row with `text` (see [`label`]) on the left and `control` on the right, aligned with the
/// label. In a narrow page the control goes below the text. A full-width child added to the
/// row (an [`error`]) gets a line of its own.
pub fn row(text: Div, control: impl IntoElement) -> Div {
    block()
        .flex_row()
        .flex_wrap()
        .items_start()
        .justify_between()
        .gap_x(zpx(16.))
        .child(text.flex_1().min_w(zpx(200.)))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .min_w_0()
                .max_w_full()
                .ml_auto()
                .child(control),
        )
}

/// A setting's label with its explanation below.
pub fn label(label: impl Into<SharedString>, about: Option<&'static str>, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(zpx(4.))
        .min_w_0()
        .child(div().text_color(theme.foreground).child(label.into()))
        .children(about.map(|a| explanation(a, theme)))
}

/// A label with a path or other identifiers below, in the monospace font and cut off.
pub fn label_mono(
    label: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    theme: &Theme,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(zpx(2.))
        .min_w_0()
        .child(div().text_color(theme.foreground).child(label.into()))
        .child(
            div()
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .font_family(theme.mono_font_family.clone())
                .child(detail.into()),
        )
}

/// Small muted text that explains a setting.
pub fn explanation(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.into())
}

/// Why a setting could not be changed.
pub fn error(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div().w_full().text_color(theme.danger).child(text.into())
}
