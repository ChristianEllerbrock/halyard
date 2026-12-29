//! The "Kind of work", "Workers" and "Merging" sections of the "Project settings" page.
//! Each is a view of its own, so that the page can put others between them.

use crate::panels::settings_ui as ui;
use crate::state::AppModel;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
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

/// A setting of these sections, to show an error at the one it belongs to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Setting {
    Research,
    Workers,
    Preferred,
    AutoMerge,
    FastForward,
    TellOrchestrator,
}

pub struct ScopeSettings {
    part: Part,
    scope: Scope,
    model: Entity<AppModel>,
    error: Option<(Setting, String)>,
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
        setting: Setting,
        change: impl FnOnce(&mut AppModel, Scope, &mut Context<AppModel>) -> anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        let scope = self.scope;
        let res = self.model.update(cx, |m, cx| change(m, scope, cx));
        self.error = res.err().map(|e| (setting, e.to_string()));
        cx.notify();
    }

    /// `row` with the error of `setting`, if changing it failed.
    fn with_error(&self, row: Div, setting: Setting, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        match &self.error {
            Some((failed, why)) if *failed == setting => row.child(ui::error(why.clone(), theme)),
            _ => row,
        }
    }

    fn kind_of_work(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let theme = cx.theme().clone();
        let research = self.model.read(cx).research(self.scope);
        let row = ui::row(
            ui::label(
                "Research project",
                Some(
                    "For collecting facts from web sites instead of writing code, in all its \
                     repositories. The AIs confirm the subject, note a source for every figure \
                     and check it in a second task. Each topic gets a folder in one of the \
                     repositories with its data (JSON), sources.csv and report.md. An \
                     orchestrator that is running learns of a change when it is started again.",
                ),
                &theme,
            ),
            Switch::new("research")
                .checked(research)
                .accessibility_label("Research project")
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let on = *checked;
                    this.change(
                        Setting::Research,
                        |m, scope, cx| m.set_research(scope, on, cx),
                        cx,
                    );
                })),
        );
        vec![self.with_error(row, Setting::Research, cx)]
    }

    fn workers(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let theme = cx.theme().clone();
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
                        this.change(
                            Setting::Workers,
                            |m, scope, cx| m.set_worker(scope, &n, on, cx),
                            cx,
                        );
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
                                        Setting::Preferred,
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
        let allowed = ui::block()
            .child(ui::label(
                "AIs that may take tasks",
                Some("The orchestrator never gives a task to an AI that is not ticked."),
                &theme,
            ))
            .child(checks);
        let preferred = ui::row(
            ui::label(
                "Preferred AI",
                Some(
                    "The orchestrator gives every task to it unless you name another one in the \
                     chat. It marks each task easy, medium or hard; the AI's models for them are \
                     set in Settings \u{2192} AIs.",
                ),
                &theme,
            ),
            preferred_menu,
        );
        vec![
            self.with_error(allowed, Setting::Workers, cx),
            self.with_error(preferred, Setting::Preferred, cx),
        ]
    }

    fn merging(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        let auto = m.auto_merge(self.scope);
        let fast_forward = m.fast_forward(self.scope);
        let tell = m.tell_orchestrator(self.scope);
        let auto_merge = ui::row(
            ui::label(
                "Allow auto-merge when no conflicts",
                Some(
                    "The orchestrator merges reviewed tasks without asking you. A merge that \
                     would conflict is not made: the task stays in review and the orchestrator \
                     has the agent resolve it. Turning this on also approves merges that are \
                     waiting for you.",
                ),
                &theme,
            ),
            Switch::new("auto-merge")
                .checked(auto)
                .accessibility_label("Allow auto-merge when no conflicts")
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let on = *checked;
                    this.change(
                        Setting::AutoMerge,
                        |m, scope, cx| m.set_auto_merge(scope, on, cx),
                        cx,
                    );
                })),
        );
        let forward = ui::row(
            ui::label(
                "Fast-forward when possible",
                Some(
                    "A task's commits go straight onto the branch, without a merge commit, \
                     unless the branch has moved on since the task started. Turned off, every \
                     merge makes a merge commit.",
                ),
                &theme,
            ),
            Switch::new("fast-forward")
                .checked(fast_forward)
                .accessibility_label("Fast-forward when possible")
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let on = *checked;
                    this.change(
                        Setting::FastForward,
                        |m, scope, cx| m.set_fast_forward(scope, on, cx),
                        cx,
                    );
                })),
        );
        let tell = ui::row(
            ui::label(
                "Tell the orchestrator when a task finishes",
                Some(
                    "When a task is ready for review or failed while the orchestrator is idle, \
                     Halyard types a short message into its terminal, so that it looks at the \
                     task. Never while it works, asks you something, or has text of yours that \
                     is not sent. Works with claude and copilot; grok and agy cannot tell \
                     Halyard that they are idle, so they get no messages.",
                ),
                &theme,
            ),
            Switch::new("tell-orchestrator")
                .checked(tell)
                .accessibility_label("Tell the orchestrator when a task finishes")
                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                    let on = *checked;
                    this.change(
                        Setting::TellOrchestrator,
                        |m, scope, cx| m.set_tell_orchestrator(scope, on, cx),
                        cx,
                    );
                })),
        );
        let tools = ui::block().items_start().child(
            Button::new("orchestrator-tools")
                .small()
                .link()
                .label("See the orchestrator's tools")
                .on_click(|_, window, cx| {
                    crate::settings_dialog::open_at(
                        crate::settings_dialog::Section::Tools,
                        window,
                        cx,
                    )
                }),
        );
        vec![
            self.with_error(auto_merge, Setting::AutoMerge, cx),
            self.with_error(forward, Setting::FastForward, cx),
            self.with_error(tell, Setting::TellOrchestrator, cx),
            tools,
        ]
    }
}

impl Render for ScopeSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, rows) = match self.part {
            Part::KindOfWork => ("Kind of work", self.kind_of_work(cx)),
            Part::Workers => ("Workers", self.workers(cx)),
            Part::Merging => ("Merging", self.merging(cx)),
        };
        let theme = cx.theme();
        ui::section(title, None, ui::card(rows, theme), theme)
    }
}
