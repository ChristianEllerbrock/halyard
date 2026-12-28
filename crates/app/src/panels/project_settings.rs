//! Center tab "Project settings": the one page of a project, whether it has one repository or
//! several (a `Workspace` inside). Its name, repositories, then what holds for all of them:
//! code or research, which AIs take its tasks, how tasks are merged, credentials, the wrap-up,
//! and removing it.

use crate::panels::credentials::CredentialsSection;
use crate::panels::scope_settings::{Part, ScopeSettings};
use crate::panels::settings_ui as ui;
use crate::panels::wrap_up::WrapUpSection;
use crate::state::{AppModel, CenterView, ModelEvent, OpenTarget};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::gpui::{
    App, AppContext as _, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div,
};
use orch_core::model::{ProjectId, Scope};

pub struct ProjectSettingsPanel {
    scope: Scope,
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
    /// Whether it is its group's displayed tab, as it last reported.
    active: bool,
    page: Page,
}

/// The parts of the page that are views of their own; built anew when the scope changes.
struct Page {
    error: Option<String>,
    /// Saved when the field loses focus or on Return.
    name: Entity<InputState>,
    _name: Subscription,
    work: Entity<ScopeSettings>,
    workers: Entity<ScopeSettings>,
    merging: Entity<ScopeSettings>,
    credentials: Entity<CredentialsSection>,
    wrap_up: Entity<WrapUpSection>,
}

impl ProjectSettingsPanel {
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// What the tab is opened as.
    pub fn target_of(scope: Scope) -> OpenTarget {
        match scope {
            Scope::Project(project) => OpenTarget::ProjectSettings { project },
            Scope::Workspace(workspace) => OpenTarget::WorkspaceSettings { workspace },
        }
    }

    pub fn new(scope: Scope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            scope,
            model,
            focus_handle: cx.focus_handle(),
            active: false,
            page: Self::page(scope, window, cx),
        }
    }

    /// The project became one with several repositories: the same tab shows its page.
    pub fn set_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.active {
            AppModel::report_view(self.view(), false, cx);
        }
        self.scope = scope;
        self.page = Self::page(scope, window, cx);
        if self.active {
            AppModel::report_view(self.view(), true, cx);
        }
        cx.notify();
    }

    fn page(scope: Scope, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let current = AppModel::global(cx)
            .read(cx)
            .scope_name(scope)
            .unwrap_or_default();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(current));
        let subscription = cx.subscribe(&name, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let name = input.read(cx).value().to_string();
                let scope = this.scope;
                let res = this.model.update(cx, |m, cx| m.rename(scope, &name, cx));
                this.page.error = res.err().map(|e| format!("{e:#}"));
                cx.notify();
            }
        });
        Page {
            error: None,
            name,
            _name: subscription,
            work: cx.new(|cx| ScopeSettings::new(Part::KindOfWork, scope, cx)),
            workers: cx.new(|cx| ScopeSettings::new(Part::Workers, scope, cx)),
            merging: cx.new(|cx| ScopeSettings::new(Part::Merging, scope, cx)),
            credentials: cx.new(|cx| CredentialsSection::new(scope, cx)),
            wrap_up: cx.new(|cx| WrapUpSection::new(scope, window, cx)),
        }
    }

    fn view(&self) -> CenterView {
        CenterView::Target(Self::target_of(self.scope))
    }

    /// The project's repositories, each with a button to remove it while there are several,
    /// and "Add repository…".
    fn repositories(&self, cx: &App) -> Div {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        let repositories = m.repositories(self.scope);
        let several = repositories.len() > 1;
        let scope = self.scope;

        let mut rows = Vec::new();
        for (ix, (project, name)) in repositories.into_iter().enumerate() {
            let path = m
                .project_root(project)
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            rows.push(repository_row(
                ix, scope, project, name, path, several, &theme,
            ));
        }
        let about = if several {
            "Each task belongs to one of them and is merged there; its agent can read the others. \
             A task that depends on one in another repository starts when that one is merged. A \
             running orchestrator is told about a repository you add when it next starts."
        } else {
            "Add a repository to have one orchestrator work on several that belong together."
        };
        rows.push(
            ui::block()
                .child(
                    div().flex().flex_row().child(
                        Button::new("add-repository")
                            .small()
                            .outline()
                            .icon(IconName::FolderPlus)
                            .label("Add repository\u{2026}")
                            .on_click(move |_, window, cx| {
                                crate::workspace_dialogs::ask_add(scope, window, cx)
                            }),
                    ),
                )
                .child(ui::explanation(about, &theme)),
        );
        ui::section(
            "Repositories",
            several.then_some("One orchestrator works on these repositories together."),
            ui::card(rows, &theme),
            &theme,
        )
    }

    /// Removing the project; one with several repositories can also be split into one
    /// project per repository.
    fn removal(&self, cx: &App) -> Div {
        let theme = cx.theme().clone();
        let scope = self.scope;
        let mut rows = Vec::new();
        if let Scope::Workspace(id) = scope
            && self.model.read(cx).several(scope)
        {
            rows.push(ui::row(
                ui::label(
                    "Split into single projects",
                    Some(
                        "Every repository becomes a project of its own. Tasks and files stay; \
                         this project's settings, handoff note and wrap-up text are deleted.",
                    ),
                    &theme,
                ),
                Button::new("split-project")
                    .small()
                    .outline()
                    .label("Split into single projects\u{2026}")
                    .on_click(move |_, window, cx| {
                        crate::workspace_dialogs::ask_split(id, window, cx)
                    }),
            ));
        }
        rows.push(ui::row(
            ui::label(
                "Remove from Halyard",
                Some(
                    "Deletes the project's tasks and threads in Halyard. Your folders and files \
                     stay. A dialog asks first.",
                ),
                &theme,
            ),
            Button::new("remove-project")
                .small()
                .danger()
                .outline()
                .label("Remove project\u{2026}")
                .on_click(move |_, _, cx| {
                    AppModel::global(cx)
                        .update(cx, |_, cx| cx.emit(ModelEvent::AskRemoveProject(scope)));
                }),
        ));
        let card = ui::card(rows, &theme).border_color(theme.danger.opacity(0.45));
        ui::section("Remove project", None, card, &theme)
    }
}

fn repository_row(
    ix: usize,
    scope: Scope,
    project: ProjectId,
    name: String,
    path: String,
    several: bool,
    theme: &gpui_kit::component::Theme,
) -> Div {
    let label = if several && ix == 0 {
        format!("{name} (orchestrator starts here)")
    } else {
        name.clone()
    };
    let text = ui::label_mono(label, path, theme);
    match scope {
        Scope::Workspace(id) if several => ui::row(
            text,
            Button::new(("remove-repository", ix))
                .small()
                .ghost()
                .icon(IconName::Trash)
                .tooltip(SharedString::from(format!(
                    "Remove {name} from the project"
                )))
                .on_click(move |_, window, cx| {
                    crate::workspace_dialogs::ask_remove_repository(id, project, window, cx)
                }),
        ),
        _ => ui::block().child(text),
    }
}

impl gpui_kit::base::dock::Panel for ProjectSettingsPanel {
    fn panel_name(&self) -> &'static str {
        match self.scope {
            Scope::Project(_) => "project_settings",
            Scope::Workspace(_) => "workspace_settings",
        }
    }

    fn dump(&self, _: &App) -> gpui_kit::base::dock::PanelState {
        let name = self.panel_name();
        match self.scope {
            Scope::Project(project) => {
                crate::layout::panel_state(name, &crate::layout::ProjectInfo { project })
            }
            Scope::Workspace(workspace) => {
                crate::layout::panel_state(name, &crate::layout::WorkspaceInfo { workspace })
            }
        }
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        AppModel::report_view(self.view(), active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.active = false;
        AppModel::report_view(self.view(), false, cx);
    }
}

impl Panel for ProjectSettingsPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            SharedString::from("Project settings"),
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
        let root = ui::page("project-settings")
            .bg(theme.background)
            .track_focus(&self.focus_handle);
        let Some(name) = self.model.read(cx).scope_name(self.scope) else {
            return root.child(
                ui::column()
                    .text_color(theme.muted_foreground)
                    .child("This project was removed."),
            );
        };
        let page = &self.page;
        let mut name_row = ui::block().child(Input::new(&page.name));
        if let Some(e) = &page.error {
            name_row = name_row.child(ui::error(e.clone(), &theme));
        }

        root.child(
            ui::column()
                .child(ui::title("Project settings", Some(name.into()), &theme))
                .child(ui::section(
                    "Name",
                    None,
                    ui::card([name_row], &theme),
                    &theme,
                ))
                .child(self.repositories(cx))
                .child(page.work.clone())
                .child(page.workers.clone())
                .child(page.merging.clone())
                .child(page.credentials.clone())
                .child(page.wrap_up.clone())
                .child(self.removal(cx)),
        )
    }
}
