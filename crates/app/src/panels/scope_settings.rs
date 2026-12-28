//! The "KIND OF WORK", "WORKERS" and "MERGING" sections of a project's or workspace's
//! settings. Each is a view of its own, so that the pages can put others between them.

use crate::state::AppModel;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    Context, Div, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window, div,
};
use orch_core::model::Scope;

/// Which section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    KindOfWork,
    Workers,
    Merging,
}

pub struct ScopeSettings {
    part: Part,
    scope: Scope,
    model: Entity<AppModel>,
    error: Option<String>,
}

impl ScopeSettings {
    pub fn new(part: Part, scope: Scope, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            part,
            scope,
            model,
            error: None,
        }
    }

    /// Change a setting, and say why when that fails.
    fn change(
        &mut self,
        change: impl FnOnce(&mut AppModel, Scope, &mut Context<AppModel>) -> anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        let scope = self.scope;
        let res = self.model.update(cx, |m, cx| change(m, scope, cx));
        self.error = res.err().map(|e| e.to_string());
        cx.notify();
    }

    fn kind_of_work(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let (label, text) = match self.scope {
            Scope::Project(_) => (
                "Research project",
                "For collecting facts from web sites instead of writing code. The AIs confirm \
                 the subject, note a source for every figure and check it in a second task. \
                 Each topic gets a folder with its data (JSON), sources.csv and report.md. An \
                 orchestrator that is running learns of a change when it is started again.",
            ),
            Scope::Workspace(_) => (
                "Research workspace",
                "For collecting facts from web sites instead of writing code, in all \
                 repositories of the workspace. The AIs confirm the subject, note a source for \
                 every figure and check it in a second task. Each topic gets a folder with its \
                 data (JSON), sources.csv and report.md, in one of the repositories. An \
                 orchestrator that is running learns of a change when it is started again.",
            ),
        };
        let research = self.model.read(cx).research(self.scope);
        column()
            .child(
                Checkbox::new("research")
                    .checked(research)
                    .label(label)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let on = *checked;
                        this.change(|m, scope, cx| m.set_research(scope, on, cx), cx);
                    })),
            )
            .child(div().text_sm().text_color(muted).child(text))
    }

    fn workers(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let m = self.model.read(cx);
        let agents: Vec<String> = m.agents().into_iter().map(|a| a.name).collect();
        let workers = m.workers(self.scope);
        let preferred = m.preferred_worker(self.scope);

        let mut checks = div().flex().flex_row().flex_wrap().gap_4();
        for (ix, name) in agents.iter().enumerate() {
            let allowed = workers.contains(name);
            let n = name.clone();
            checks = checks.child(
                Checkbox::new(("worker", ix))
                    .checked(allowed)
                    .label(name.clone())
                    // The last allowed AI stays allowed.
                    .disabled(allowed && workers.len() == 1)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        let on = *checked;
                        this.change(|m, scope, cx| m.set_worker(scope, &n, on, cx), cx);
                    })),
            );
        }
        let this = cx.entity().downgrade();
        let preferred_menu = Button::new("preferred-worker")
            .small()
            .outline()
            .label(
                preferred
                    .clone()
                    .unwrap_or_else(|| "None: the orchestrator chooses".into()),
            )
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let options = std::iter::once(None).chain(workers.iter().cloned().map(Some));
                for option in options {
                    let this = this.clone();
                    let text = option
                        .clone()
                        .unwrap_or_else(|| "None: the orchestrator chooses".into());
                    menu = menu.item(
                        PopupMenuItem::new(text)
                            .checked(option == preferred)
                            .on_click(move |_, _, cx| {
                                let option = option.clone();
                                let _ = this.update(cx, |this, cx| {
                                    this.change(
                                        |m, scope, cx| {
                                            m.set_preferred_worker(scope, option.as_deref(), cx)
                                        },
                                        cx,
                                    );
                                });
                            }),
                    );
                }
                menu
            });
        column()
            .child(div().text_sm().child("AIs that may take tasks"))
            .child(checks)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().text_sm().child("Preferred AI"))
                    .child(preferred_menu),
            )
            .child(div().text_sm().text_color(muted).child(
                "The orchestrator gives every task to the preferred AI unless you name another \
                 one in the chat, and never to an AI that is not ticked. It marks each task \
                 easy, medium or hard; the AI's models for them are set in Settings \u{2192} \
                 AIs.",
            ))
    }

    fn merging(&self, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let m = self.model.read(cx);
        let auto = m.auto_merge(self.scope);
        let fast_forward = m.fast_forward(self.scope);
        column()
            .child(
                Checkbox::new("auto-merge")
                    .checked(auto)
                    .label("Allow auto-merge when no conflicts")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let on = *checked;
                        this.change(|m, scope, cx| m.set_auto_merge(scope, on, cx), cx);
                    })),
            )
            .child(div().text_sm().text_color(muted).child(
                "The orchestrator merges reviewed tasks without asking you. A merge that would \
                 conflict is not made: the task stays in review and the orchestrator has the \
                 agent resolve it. Turning this on also approves merges that are waiting for \
                 you.",
            ))
            .child(
                Checkbox::new("fast-forward")
                    .checked(fast_forward)
                    .label("Fast-forward when possible")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        let on = *checked;
                        this.change(|m, scope, cx| m.set_fast_forward(scope, on, cx), cx);
                    })),
            )
            .child(div().text_sm().text_color(muted).child(
                "A task's commits go straight onto the branch, without a merge commit, unless \
                 the branch has moved on since the task started. Turned off, every merge makes \
                 a merge commit.",
            ))
            .child(
                div().child(
                    Button::new("orchestrator-tools")
                        .xsmall()
                        .ghost()
                        .label("See the orchestrator's tools")
                        .on_click(|_, window, cx| {
                            crate::settings_dialog::open_at(
                                crate::settings_dialog::Section::Tools,
                                window,
                                cx,
                            )
                        }),
                ),
            )
    }
}

fn column() -> Div {
    div().flex().flex_col().gap_2()
}

impl Render for ScopeSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (title, content) = match self.part {
            Part::KindOfWork => ("KIND OF WORK", self.kind_of_work(cx)),
            Part::Workers => ("WORKERS", self.workers(cx)),
            Part::Merging => ("MERGING", self.merging(cx)),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(content.when_some(self.error.clone(), |d, e| {
                d.child(div().text_sm().text_color(theme.danger).child(e))
            }))
    }
}
