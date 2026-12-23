//! Center tab: one project's settings: code or research, which AIs take its tasks, credentials, the
//! wrap-up, how tasks are merged.

use crate::panels::credentials::CredentialsSection;
use crate::panels::wrap_up::WrapUpSection;
use crate::state::{AppModel, CenterView, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dock::Panel;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::ProjectId;

pub struct ProjectSettingsPanel {
    project: ProjectId,
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
    error: Option<String>,
    credentials: Entity<CredentialsSection>,
    wrap_up: Entity<WrapUpSection>,
}

impl ProjectSettingsPanel {
    pub fn project(&self) -> ProjectId {
        self.project
    }

    pub fn new(project: ProjectId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let wrap_up = cx.new(|cx| WrapUpSection::new(project.into(), window, cx));
        Self {
            project,
            model,
            focus_handle: cx.focus_handle(),
            error: None,
            credentials: cx.new(|cx| CredentialsSection::new(project.into(), cx)),
            wrap_up,
        }
    }

    fn view(&self) -> CenterView {
        CenterView::Target(OpenTarget::ProjectSettings {
            project: self.project,
        })
    }
}

impl gpui_kit::base::dock::Panel for ProjectSettingsPanel {
    fn panel_name(&self) -> &'static str {
        "project_settings"
    }

    fn dump(&self, _: &App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::ProjectInfo {
                project: self.project,
            },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(self.view(), active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(self.view(), false, cx);
    }
}

impl Panel for ProjectSettingsPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            SharedString::from(self.model.read(cx).repo_tab(self.project, "Settings")),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for ProjectSettingsPanel {}

impl Focusable for ProjectSettingsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ProjectSettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = div()
            .id("project-settings")
            .size_full()
            .bg(theme.background)
            .overflow_y_scroll()
            .track_focus(&self.focus_handle);
        let project = self.project;
        let m = self.model.read(cx);
        let Some(p) = m.project(project) else {
            return root.child(
                div()
                    .p_6()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("This project was removed."),
            );
        };
        let (name, path) = (p.name.clone(), p.root.display().to_string());
        let research = m.research(project);
        let auto = m.auto_merge(project);
        let fast_forward = m.fast_forward(project);
        let agents: Vec<String> = m.agents().into_iter().map(|a| a.name).collect();
        let workers = m.workers(project);
        let preferred = m.preferred_worker(project);
        let error = self.error.clone();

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
                        let res = this
                            .model
                            .update(cx, |m, cx| m.set_worker(project, &n, on, cx));
                        this.error = res.err().map(|e| e.to_string());
                        cx.notify();
                    })),
            );
        }
        let this = cx.entity().downgrade();
        let menu_workers = workers.clone();
        let menu_preferred = preferred.clone();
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
                let options = std::iter::once(None).chain(menu_workers.iter().cloned().map(Some));
                for option in options {
                    let this = this.clone();
                    let text = option
                        .clone()
                        .unwrap_or_else(|| "None: the orchestrator chooses".into());
                    menu = menu.item(
                        PopupMenuItem::new(text)
                            .checked(option == menu_preferred)
                            .on_click(move |_, _, cx| {
                                let option = option.clone();
                                let _ = this.update(cx, |this, cx| {
                                    let res = this.model.update(cx, |m, cx| {
                                        m.set_preferred_worker(project, option.as_deref(), cx)
                                    });
                                    this.error = res.err().map(|e| e.to_string());
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            });
        let section = |title: &'static str| {
            div()
                .pt_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(title)
        };

        root.child(
            div()
                .max_w(zpx(640.))
                .p_6()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Project settings"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(name),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .font_family(theme.mono_font_family.clone())
                                .child(path),
                        ),
                )
                .child(section("KIND OF WORK"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            Checkbox::new("research")
                                .checked(research)
                                .label("Research project")
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let on = *checked;
                                    let res = this
                                        .model
                                        .update(cx, |m, cx| m.set_research(project, on, cx));
                                    this.error = res.err().map(|e| e.to_string());
                                    cx.notify();
                                })),
                        )
                        .child(div().text_sm().text_color(theme.muted_foreground).child(
                            "For collecting facts from web sites instead of writing code. The \
                             AIs confirm the subject, note a source for every figure and check \
                             it in a second task. Each topic gets a folder with its data \
                             (JSON), sources.csv and report.md. An orchestrator that is \
                             running learns of a change when it is started again.",
                        )),
                )
                .child(section("WORKERS"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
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
                        .child(div().text_sm().text_color(theme.muted_foreground).child(
                            "The orchestrator gives every task to the preferred AI unless you \
                             name another one in the chat, and never to an AI that is not \
                             ticked. It marks each task hard or easy; the AI's models for hard \
                             and easy tasks are set in Settings \u{2192} AIs.",
                        )),
                )
                .child(self.credentials.clone())
                .child(self.wrap_up.clone())
                .child(section("MERGING"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            Checkbox::new("auto-merge")
                                .checked(auto)
                                .label("Allow auto-merge when no conflicts")
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let on = *checked;
                                    let res = this
                                        .model
                                        .update(cx, |m, cx| m.set_auto_merge(project, on, cx));
                                    this.error = res.err().map(|e| e.to_string());
                                    cx.notify();
                                })),
                        )
                        .child(div().text_sm().text_color(theme.muted_foreground).child(
                            "The orchestrator merges reviewed tasks without asking you. A merge \
                             that would conflict is not made: the task stays in review and the \
                             orchestrator has the agent resolve it. Turning this on also \
                             approves merges that are waiting for you.",
                        ))
                        .child(
                            Checkbox::new("fast-forward")
                                .checked(fast_forward)
                                .label("Fast-forward when possible")
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let on = *checked;
                                    let res = this
                                        .model
                                        .update(cx, |m, cx| m.set_fast_forward(project, on, cx));
                                    this.error = res.err().map(|e| e.to_string());
                                    cx.notify();
                                })),
                        )
                        .child(div().text_sm().text_color(theme.muted_foreground).child(
                            "A task's commits go straight onto the branch, without a merge \
                             commit, unless the branch has moved on since the task started. \
                             Turned off, every merge makes a merge commit.",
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
                        .when_some(error, |d, e| {
                            d.child(div().text_sm().text_color(theme.danger).child(e))
                        }),
                ),
        )
    }
}
