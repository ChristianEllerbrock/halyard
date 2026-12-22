//! The Git page of the settings dialog: how often to fetch.

use crate::fetch::{Fetcher, INTERVALS};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};

#[derive(Default)]
pub struct GitPanel {
    error: Option<String>,
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let current = Fetcher::global(cx).read(cx).minutes();
        let mut choices = div().flex().flex_row().gap_2();
        for minutes in INTERVALS {
            let label = match minutes {
                0 => "Off".to_string(),
                1 => "Every minute".into(),
                m => format!("Every {m} minutes"),
            };
            choices = choices.child(
                Button::new(("fetch-every", minutes as usize))
                    .small()
                    .label(label)
                    .when(minutes == current, |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let res =
                            Fetcher::global(cx).update(cx, |f, cx| f.set_minutes(minutes, cx));
                        this.error = res.err().map(|e| format!("{e:#}"));
                        cx.notify();
                    })),
            );
        }
        div()
            .id("git-settings")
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
                    .child("Git"),
            )
            .child(div().pt_2().child("Fetch automatically"))
            .child(choices)
            .child(div().text_color(theme.muted_foreground).child(
                "Gets the newest state of the remote branches for the project you are looking at. \
                 Your files and local branches stay as they are. The Fetch button above the Graph \
                 works at any time.",
            ))
            .children(
                self.error
                    .clone()
                    .map(|e| div().text_color(theme.danger).child(e)),
            )
    }
}
