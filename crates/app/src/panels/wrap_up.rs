//! The "Wrap-up" section of the "Project settings" page: what "Wrap up" asks the
//! orchestrator, and the last handoff note.

use crate::file_links::Places;
use crate::panels::fold::fold_header;
use crate::panels::linked;
use crate::panels::settings_ui as ui;
use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::Scope;

pub struct WrapUpSection {
    scope: Scope,
    model: Entity<AppModel>,
    /// Saved when the field loses focus.
    text: Entity<TextareaState>,
    error: Option<String>,
    /// Whether the last handoff note is unfolded; folded by default, as it is long.
    handoff_open: bool,
}

impl WrapUpSection {
    pub fn new(scope: Scope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let prompt = model.read(cx).wrap_up_prompt(scope);
        let text = cx.new(|cx| TextareaState::new(window, cx).default_value(prompt));
        cx.subscribe(&text, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Blur) {
                let text = input.read(cx).value().to_string();
                this.save(Some(&text), cx);
            }
        })
        .detach();
        Self {
            scope,
            model,
            text,
            error: None,
            handoff_open: false,
        }
    }

    fn save(&mut self, text: Option<&str>, cx: &mut Context<Self>) {
        let scope = self.scope;
        let res = self
            .model
            .update(cx, |m, cx| m.set_wrap_up_prompt(scope, text, cx));
        self.error = res.err().map(|e| e.to_string());
        cx.notify();
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(None, cx);
        let prompt = self.model.read(cx).wrap_up_prompt(self.scope);
        self.text
            .update(cx, |i, cx| i.set_value(prompt, window, cx));
    }
}

impl Render for WrapUpSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let handoff = self.model.read(cx).handoff(self.scope);
        // The orchestrator works in the project's folder; with several repositories, in the
        // first.
        let places = {
            let model = self.model.read(cx);
            model
                .scope_projects(self.scope)
                .first()
                .and_then(|&p| Some(Places::of_project(p, model.project_root(p)?)))
                .unwrap_or_default()
        };
        let prompt = ui::block()
            .child(ui::label(
                "What \u{201c}Wrap up\u{201d} asks the orchestrator",
                Some(
                    "Use Wrap up at the Orchestrator tab while the orchestrator runs. When you \
                     quit after the orchestrator has worked, Halyard offers to wrap up first. \
                     The orchestrator ends with a handoff note, which the next new session gets \
                     with its instructions, together with the open work Halyard knows of.",
                ),
                &theme,
            ))
            .child(Textarea::new(&self.text).h(zpx(150.)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("wrap-up-reset")
                            .small()
                            .outline()
                            .label("Reset to default")
                            .on_click(cx.listener(|this, _, window, cx| this.reset(window, cx))),
                    )
                    .child(ui::explanation("Saved when you leave the field.", &theme)),
            )
            .when_some(self.error.clone(), |d, e| d.child(ui::error(e, &theme)));
        let last = match handoff {
            None => ui::block().child(
                div()
                    .text_color(theme.muted_foreground)
                    .child("No handoff saved yet."),
            ),
            Some(h) => {
                let saved = format!(
                    "Last handoff, saved {}",
                    h.saved_at
                        .with_timezone(&chrono::Local)
                        .format("%-d %b %Y, %H:%M")
                );
                let open = self.handoff_open;
                ui::block()
                    .child(
                        fold_header("wrap-up-handoff", saved, open, &theme).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.handoff_open = !this.handoff_open;
                                cx.notify();
                            },
                        )),
                    )
                    .when(open, |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .p_3()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .child(linked::markdown("handoff-note", h.note, &places)),
                        )
                    })
            }
        };
        ui::section("Wrap-up", None, ui::card([prompt, last], &theme), &theme)
    }
}
