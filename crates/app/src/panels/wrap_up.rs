//! The "WRAP-UP" section of the "Project settings" page: what "Wrap up" asks the
//! orchestrator, and the last handoff note.

use crate::file_links::Places;
use crate::panels::linked;
use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div,
};
use orch_core::model::Scope;

pub struct WrapUpSection {
    scope: Scope,
    model: Entity<AppModel>,
    /// Saved when the field loses focus.
    text: Entity<TextareaState>,
    error: Option<String>,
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
        let muted = theme.muted_foreground;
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
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().pt_2().text_xs().text_color(muted).child("WRAP-UP"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child("What \u{201c}Wrap up\u{201d} asks the orchestrator"),
                    )
                    .child(Textarea::new(&self.text).h(zpx(150.)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("wrap-up-reset")
                                    .xsmall()
                                    .ghost()
                                    .label("Reset to default")
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.reset(window, cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child("Saved when you leave the field."),
                            ),
                    )
                    .child(div().text_sm().text_color(muted).child(
                        "Use Wrap up at the Orchestrator tab while the orchestrator runs. When \
                         you quit after the orchestrator has worked, Halyard offers to wrap up \
                         first. The orchestrator ends with a handoff note, which the next new \
                         session gets with its instructions, together with the open work Halyard \
                         knows of.",
                    ))
                    .when_some(self.error.clone(), |d, e| {
                        d.child(div().text_sm().text_color(theme.danger).child(e))
                    })
                    .child(div().pt_1().text_sm().child(match &handoff {
                        Some(h) => format!(
                            "Last handoff, saved {}",
                            h.saved_at
                                .with_timezone(&chrono::Local)
                                .format("%-d %b %Y, %H:%M")
                        ),
                        None => "No handoff saved yet.".to_string(),
                    }))
                    .when_some(handoff, |d, h| {
                        d.child(
                            div()
                                .p_3()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .text_sm()
                                .child(linked::markdown("handoff-note", h.note, &places)),
                        )
                    }),
            )
    }
}
