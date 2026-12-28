//! Center tab: the settings of one project, for the work done in it on its own: code or
//! research, which AIs take its tasks, credentials, the wrap-up, how tasks are merged.

use crate::panels::credentials::CredentialsSection;
use crate::panels::scope_settings::{Part, ScopeSettings};
use crate::panels::wrap_up::WrapUpSection;
use crate::state::{AppModel, CenterView, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dock::Panel;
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
    work: Entity<ScopeSettings>,
    workers: Entity<ScopeSettings>,
    merging: Entity<ScopeSettings>,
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
            work: cx.new(|cx| ScopeSettings::new(Part::KindOfWork, project.into(), cx)),
            workers: cx.new(|cx| ScopeSettings::new(Part::Workers, project.into(), cx)),
            merging: cx.new(|cx| ScopeSettings::new(Part::Merging, project.into(), cx)),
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
        let m = self.model.read(cx);
        let Some(p) = m.project(self.project) else {
            return root.child(
                div()
                    .p_6()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("This project was removed."),
            );
        };
        let (name, path) = (p.name.clone(), p.root.display().to_string());
        let shared = m
            .workspaces()
            .iter()
            .any(|w| w.projects.contains(&self.project));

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
                .when(shared, |d| {
                    d.child(div().text_sm().text_color(theme.muted_foreground).child(
                        "These settings apply to work done in this project on its own. Work \
                         done in a workspace follows the workspace's settings.",
                    ))
                })
                .child(self.work.clone())
                .child(self.workers.clone())
                .child(self.credentials.clone())
                .child(self.wrap_up.clone())
                .child(self.merging.clone()),
        )
    }
}
