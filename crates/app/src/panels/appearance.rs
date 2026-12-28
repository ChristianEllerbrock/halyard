//! The Appearance page of the settings dialog: the zoom.

use crate::panels::settings_ui as ui;
use crate::zoom;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{Context, IntoElement, ParentElement as _, Render, Window};

#[derive(Default)]
pub struct AppearancePanel {
    error: Option<String>,
}

impl Render for AppearancePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let levels =
            ButtonGroup::new("zoom-levels")
                .small()
                .children(zoom::LEVELS.into_iter().map(|level| {
                    let on = level == zoom::percent();
                    Button::new(("zoom", level as usize))
                        .label(format!("{level} %"))
                        .selected(on)
                        .when(on, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.error = zoom::set(level, cx).err().map(|e| format!("{e:#}"));
                            cx.notify();
                        }))
                }));
        let mut row = ui::block()
            .child(ui::label(
                "Zoom",
                Some("The size of everything in Halyard, including the terminals."),
                &theme,
            ))
            .child(levels);
        if let Some(e) = &self.error {
            row = row.child(ui::error(e.clone(), &theme));
        }
        ui::page("appearance").child(
            ui::column()
                .child(ui::title("Appearance", None, &theme))
                .child(ui::card([row], &theme)),
        )
    }
}
