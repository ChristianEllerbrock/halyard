//! Center tab: a workspace's settings, which apply to all its repositories: its name and
//! repositories, then what a project's settings have too.

use crate::panels::credentials::CredentialsSection;
use crate::panels::scope_settings::{Part, ScopeSettings};
use crate::panels::wrap_up::WrapUpSection;
use crate::state::{AppModel, CenterView, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dock::Panel;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::{ProjectId, Workspace, WorkspaceId};

pub struct WorkspaceSettingsPanel {
    workspace: WorkspaceId,
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
    error: Option<String>,
    /// Saved when the field loses focus or on Return.
    name: Entity<InputState>,
    work: Entity<ScopeSettings>,
    workers: Entity<ScopeSettings>,
    merging: Entity<ScopeSettings>,
    credentials: Entity<CredentialsSection>,
    wrap_up: Entity<WrapUpSection>,
}

impl WorkspaceSettingsPanel {
    pub fn workspace(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn new(workspace: WorkspaceId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let current = model
            .read(cx)
            .scope_name(workspace.into())
            .unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(current));
        cx.subscribe(&name, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let name = input.read(cx).value().to_string();
                this.change(|w| w.name = name, cx);
            }
        })
        .detach();
        let wrap_up = cx.new(|cx| WrapUpSection::new(workspace.into(), window, cx));
        Self {
            workspace,
            model,
            focus_handle: cx.focus_handle(),
            error: None,
            name,
            work: cx.new(|cx| ScopeSettings::new(Part::KindOfWork, workspace.into(), cx)),
            workers: cx.new(|cx| ScopeSettings::new(Part::Workers, workspace.into(), cx)),
            merging: cx.new(|cx| ScopeSettings::new(Part::Merging, workspace.into(), cx)),
            credentials: cx.new(|cx| CredentialsSection::new(workspace.into(), cx)),
            wrap_up,
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut Workspace), cx: &mut Context<Self>) {
        let Some(mut w) = self.model.read(cx).workspace(self.workspace).cloned() else {
            return;
        };
        change(&mut w);
        let res = self.model.update(cx, |m, cx| m.save_workspace(w, cx));
        self.error = res.err().map(|e| format!("{e:#}"));
        cx.notify();
    }

    fn set_project(&mut self, project: ProjectId, member: bool, cx: &mut Context<Self>) {
        self.change(
            |w| {
                w.projects.retain(|p| *p != project);
                if member {
                    w.projects.push(project);
                }
            },
            cx,
        );
    }

    fn view(&self) -> CenterView {
        CenterView::Target(OpenTarget::WorkspaceSettings {
            workspace: self.workspace,
        })
    }
}

impl gpui_kit::base::dock::Panel for WorkspaceSettingsPanel {
    fn panel_name(&self) -> &'static str {
        "workspace_settings"
    }

    fn dump(&self, _: &App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::WorkspaceInfo {
                workspace: self.workspace,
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

impl Panel for WorkspaceSettingsPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            SharedString::from("Workspace settings"),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for WorkspaceSettingsPanel {}

impl Focusable for WorkspaceSettingsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for WorkspaceSettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let root = div()
            .id("workspace-settings")
            .size_full()
            .bg(theme.background)
            .overflow_y_scroll()
            .track_focus(&self.focus_handle);
        let m = self.model.read(cx);
        let id = self.workspace;
        let Some(w) = m.workspace(id).cloned() else {
            return root.child(
                div()
                    .p_6()
                    .text_sm()
                    .text_color(muted)
                    .child("This workspace was deleted."),
            );
        };
        let projects: Vec<(ProjectId, String, String)> = m
            .projects()
            .iter()
            .map(|p| (p.id, p.name.clone(), p.root.display().to_string()))
            .collect();
        let first = w.projects.first().copied();
        let mut repos = div().flex().flex_col().gap_2();
        for (ix, (pid, name, path)) in projects.into_iter().enumerate() {
            let member = w.projects.contains(&pid);
            let label = if first == Some(pid) {
                format!("{name} (orchestrator starts here)")
            } else {
                name
            };
            repos = repos.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        Checkbox::new(("workspace-repo", ix))
                            .checked(member)
                            .label(label)
                            // The last repository stays.
                            .disabled(member && w.projects.len() == 1)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_project(pid, *checked, cx)
                            })),
                    )
                    .child(
                        div()
                            .pl_6()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .font_family(theme.mono_font_family.clone())
                            .child(path),
                    ),
            );
        }
        let section = |title: &'static str| div().pt_2().text_xs().text_color(muted).child(title);

        root.child(
            div()
                .max_w(zpx(640.))
                .p_6()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Workspace settings"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child("These settings apply to all repositories of the workspace."),
                )
                .when_some(self.error.clone(), |d, e| {
                    d.child(div().text_sm().text_color(theme.danger).child(e))
                })
                .child(section("NAME"))
                .child(Input::new(&self.name))
                .child(section("REPOSITORIES"))
                .child(repos)
                .child(div().text_sm().text_color(muted).child(
                    "One orchestrator works on these repositories together. Each task belongs to \
                     one of them and is merged there; its agent can read the others. A task that \
                     depends on one in another repository starts when that one is merged. \
                     A running orchestrator is told about a repository you add when it next \
                     starts.",
                ))
                .child(self.work.clone())
                .child(self.workers.clone())
                .child(self.credentials.clone())
                .child(self.wrap_up.clone())
                .child(self.merging.clone())
                .child(section("DELETE"))
                .child(
                    div().flex().flex_row().child(
                        Button::new("delete-workspace")
                            .small()
                            .outline()
                            .label("Delete workspace\u{2026}")
                            .on_click(move |_, window, cx| {
                                crate::workspace_dialogs::ask_delete(id, window, cx)
                            }),
                    ),
                ),
        )
    }
}
