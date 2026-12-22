//! The Appearance page of the settings dialog: the zoom.

use crate::zoom;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};

#[derive(Default)]
pub struct AppearancePanel {
    error: Option<String>,
}

impl Render for AppearancePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let mut levels = div().flex().flex_row().gap_2();
        for level in zoom::LEVELS {
            levels = levels.child(
                Button::new(("zoom", level as usize))
                    .small()
                    .label(format!("{level} %"))
                    .when(level == zoom::percent(), |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.error = zoom::set(level, cx).err().map(|e| format!("{e:#}"));
                        cx.notify();
                    })),
            );
        }
        div()
            .id("appearance")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Appearance"),
            )
            .child(div().pt_2().child("Zoom"))
            .child(levels)
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("The size of everything in Halyard, including the terminals."),
            )
            .children(
                self.error
                    .clone()
                    .map(|e| div().text_color(theme.danger).child(e)),
            )
    }
}
