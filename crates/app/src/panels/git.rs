//! The Git page of the settings dialog: how often to fetch.

use crate::fetch::{Fetcher, INTERVALS};
use crate::panels::settings_ui as ui;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{Context, IntoElement, ParentElement as _, Render, Window};

#[derive(Default)]
pub struct GitPanel {
    error: Option<String>,
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let current = Fetcher::global(cx).read(cx).minutes();
        let choices =
            ButtonGroup::new("fetch-intervals")
                .small()
                .children(INTERVALS.into_iter().map(|minutes| {
                    let label = match minutes {
                        0 => "Off".to_string(),
                        1 => "Every minute".into(),
                        m => format!("Every {m} minutes"),
                    };
                    let on = minutes == current;
                    Button::new(("fetch-every", minutes as usize))
                        .label(label)
                        .selected(on)
                        .when(on, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let res =
                                Fetcher::global(cx).update(cx, |f, cx| f.set_minutes(minutes, cx));
                            this.error = res.err().map(|e| format!("{e:#}"));
                            cx.notify();
                        }))
                }));
        let mut row = ui::block()
            .child(ui::label(
                "Fetch automatically",
                Some(
                    "Gets the newest state of the remote branches for the project you are \
                     looking at. Your files and local branches stay as they are. The Fetch \
                     button above the Graph works at any time.",
                ),
                &theme,
            ))
            .child(choices);
        if let Some(e) = &self.error {
            row = row.child(ui::error(e.clone(), &theme));
        }
        ui::page("git-settings").child(
            ui::column()
                .child(ui::title("Git", None, &theme))
                .child(ui::card([row], &theme)),
        )
    }
}
