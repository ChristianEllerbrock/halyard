//! Left dock panel: the selected project or workspace (a switcher to change or add one), its
//! Board, Graph, Stats and Settings, and its tasks.

use crate::format::selection_bg;
use crate::state::{AppModel, CenterView, ModelEvent, OpenTarget};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use orch_core::model::{ProjectId, Scope, TaskId, TaskState};

const MAX_TASKS: usize = 30;
const MAX_TITLE: usize = 40;

#[allow(dead_code)]
pub struct ProjectsPanel {
    model: Entity<AppModel>,
    error: Option<String>,
    focus_handle: FocusHandle,
}

impl ProjectsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |_, _, ev: &ModelEvent, cx| {
            if !matches!(ev, ModelEvent::Agent(_)) {
                cx.notify();
            }
        })
        .detach();
        // While a task works, its time counts up: redraw once a second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    let m = this.model.read(cx);
                    let busy = m
                        .visible_tasks()
                        .iter()
                        .any(|t| t.state == TaskState::Running);
                    if busy {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            model,
            error: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add repo".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let res = this
                    .model
                    .update(cx, |m, cx| m.add_project_or_ask(&path, cx));
                this.error = res.err().map(|e| format!("{e:#}"));
                cx.notify();
            });
        })
        .detach();
    }
}

fn state_color(state: TaskState, cx: &App) -> Hsla {
    let t = cx.theme();
    match state {
        TaskState::Running => t.blue,
        TaskState::Review => t.green,
        TaskState::Failed => t.red,
        TaskState::Note => t.muted_foreground.opacity(0.35),
        TaskState::Backlog => t.muted_foreground.opacity(0.7),
        TaskState::Done | TaskState::Cancelled => t.muted_foreground.opacity(0.35),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

impl gpui_kit::base::dock::Panel for ProjectsPanel {
    fn closable(&self, _: &gpui_kit::gpui::App) -> bool {
        false
    }

    fn panel_name(&self) -> &'static str {
        "projects"
    }
}

impl Panel for ProjectsPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Project".into())
    }
}

impl EventEmitter<PanelEvent> for ProjectsPanel {}

impl Focusable for ProjectsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ProjectsPanel {
    /// One navigation row (Board, Graph) with an icon.
    fn nav_row(
        &self,
        id: &'static str,
        icon: IconName,
        label: &'static str,
        target: OpenTarget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let active = self.model.read(cx).shows(&target);
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .cursor_pointer()
            .when(active, |d| d.bg(selection_bg(&theme)))
            .when(!active, |d| {
                d.hover(|d| d.bg(theme.list_active.opacity(0.5)))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let t = target.clone();
                this.model.update(cx, |m, cx| m.open(t, cx));
            }))
            .child(Icon::new(icon).small().text_color(theme.muted_foreground))
            .child(div().text_sm().child(label))
    }

    /// A workspace's repository with buttons for its Graph, Stats and Settings. Like the nav
    /// rows, the button whose view is displayed is highlighted; the name opens the Graph.
    fn repo_row(
        &self,
        project: ProjectId,
        name: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let views = [
            (
                "graph",
                IconName::GitGraph,
                "Graph",
                OpenTarget::History { project },
            ),
            (
                "stats",
                IconName::ChartColumn,
                "Stats",
                OpenTarget::Stats { project },
            ),
            (
                "settings",
                IconName::Settings,
                "Settings",
                OpenTarget::ProjectSettings { project },
            ),
        ];
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pl_3()
            .pr_2()
            .py_0p5()
            .child(
                Icon::new(IconName::Folder)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .id(SharedString::from(format!("repo-{project}")))
                    .flex_1()
                    .min_w_0()
                    .pl_1()
                    .truncate()
                    .text_sm()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.model.update(cx, |m, cx| {
                            m.open(OpenTarget::History { project }, cx);
                        });
                    }))
                    .child(name),
            );
        for (id, icon, tip, target) in views {
            let active = self.model.read(cx).shows(&target);
            row = row.child(
                div()
                    .rounded(px(4.))
                    .when(active, |d| d.bg(selection_bg(&theme)))
                    .child(
                        Button::new(SharedString::from(format!("repo-{id}-{project}")))
                            .ghost()
                            .xsmall()
                            .icon(icon)
                            .tooltip(tip)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let t = target.clone();
                                this.model.update(cx, |m, cx| m.open(t, cx));
                            })),
                    ),
            );
        }
        row
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let model = self.model.clone();
        let m = model.read(cx);
        let selected_project = m.selected_project();
        // A task is highlighted while its thread is the displayed tab.
        let shown_thread = match m.center_view() {
            Some(CenterView::Thread(t)) => Some(*t),
            _ => None,
        };
        let projects: Vec<(ProjectId, String)> = m
            .projects()
            .iter()
            .map(|p| (p.id, p.name.clone()))
            .collect();
        let workspaces: Vec<(Scope, String)> = m
            .workspaces()
            .iter()
            .map(|w| (w.id.into(), w.name.clone()))
            .collect();
        let scope = m.scope();
        let selected_workspace = m.selected_workspace();
        let current = scope.and_then(|s| m.scope_name(s));
        // The workspace's repositories, listed with their own views.
        let repos: Vec<(ProjectId, String)> = selected_workspace
            .map(|w| m.scope_projects(w.into()))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| Some((p, m.project(p)?.name.clone())))
            .collect();

        struct TaskRow {
            id: TaskId,
            number: u32,
            state: TaskState,
            agent: String,
            model: Option<String>,
            title: String,
            repo: Option<String>,
        }
        let tasks: Vec<TaskRow> = m
            .visible_tasks()
            .into_iter()
            .rev()
            .take(MAX_TASKS)
            .map(|t| TaskRow {
                id: t.id,
                number: t.number,
                state: t.state,
                agent: match t.state {
                    TaskState::Note => format!("note ({})", orch_runtime::note_kind(t)),
                    _ => t.agent.clone(),
                },
                model: m.task_model(t),
                title: truncate_chars(&t.title, MAX_TITLE),
                repo: m.repo_name(t.project_id),
            })
            .collect();

        if projects.is_empty() {
            return div()
                .size_full()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("No projects yet"),
                )
                .child(
                    Button::new("add-project-empty")
                        .label("Add repo\u{2026}")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.pick_folder(cx))),
                )
                .when_some(self.error.clone(), |d, e| {
                    d.child(div().text_xs().text_color(theme.red).child(e))
                });
        }

        // Project switcher: the selected project, its menu lists the others and "Add repo…".
        let this = cx.entity().downgrade();
        let switcher_model = model.clone();
        let switcher = div().px_2().pt_2().pb_1().child(
            Button::new("project-switcher")
                .ghost()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(if selected_workspace.is_some() {
                                IconName::Layers
                            } else {
                                IconName::Folder
                            })
                            .small(),
                        )
                        .child(
                            div()
                                .truncate()
                                .font_weight(gpui_kit::gpui::FontWeight::MEDIUM)
                                .child(current.unwrap_or_else(|| "Choose a project".into())),
                        ),
                )
                .dropdown_caret(true)
                .tooltip("Switch project or workspace")
                .dropdown_menu(move |mut menu, _, _| {
                    for (pid, name) in &projects {
                        let (pid, model) = (*pid, switcher_model.clone());
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(scope == Some(pid.into()))
                                .on_click(move |_, _, cx| {
                                    model.update(cx, |m, cx| m.select_scope(pid.into(), cx));
                                }),
                        );
                    }
                    if !workspaces.is_empty() {
                        menu = menu.separator().label("Workspaces");
                    }
                    for (id, name) in &workspaces {
                        let (id, model) = (*id, switcher_model.clone());
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(scope == Some(id))
                                .on_click(move |_, _, cx| {
                                    model.update(cx, |m, cx| m.select_scope(id, cx));
                                }),
                        );
                    }
                    let this = this.clone();
                    let model = switcher_model.clone();
                    menu.separator()
                        .item(
                            PopupMenuItem::new("Add repo\u{2026}")
                                .icon(IconName::FolderPlus)
                                .on_click(move |_, _, cx| {
                                    let _ = this.update(cx, |this, cx| this.pick_folder(cx));
                                }),
                        )
                        .when_some(
                            selected_project.filter(|_| selected_workspace.is_none()),
                            |menu, p| {
                                menu.item(
                                    PopupMenuItem::new("Add another repo\u{2026}")
                                        .icon(IconName::Layers)
                                        .on_click(move |_, window, cx| {
                                            crate::workspace_dialogs::ask_grow(p, window, cx)
                                        }),
                                )
                            },
                        )
                        .item(
                            PopupMenuItem::new("New workspace\u{2026}")
                                .icon(IconName::Layers)
                                .on_click(|_, window, cx| {
                                    crate::workspace_dialogs::ask_new(window, cx)
                                }),
                        )
                        .when_some(selected_workspace, |menu, id| {
                            menu.item(
                                PopupMenuItem::new("Delete workspace\u{2026}")
                                    .icon(IconName::Trash)
                                    .on_click(move |_, window, cx| {
                                        crate::workspace_dialogs::ask_delete(id, window, cx)
                                    }),
                            )
                        })
                        .item(
                            // With a workspace selected it would be unclear which one.
                            PopupMenuItem::new("Remove repo\u{2026}")
                                .icon(IconName::FolderMinus)
                                .disabled(
                                    selected_project.is_none() || selected_workspace.is_some(),
                                )
                                .on_click(move |_, _, cx| {
                                    if let Some(p) = selected_project {
                                        model.update(cx, |_, cx| {
                                            cx.emit(ModelEvent::AskRemoveProject(p))
                                        });
                                    }
                                }),
                        )
                }),
        );

        let nav = div()
            .flex()
            .flex_col()
            .pb_2()
            .child(self.nav_row(
                "nav-board",
                IconName::SquareKanban,
                "Board",
                OpenTarget::Board,
                cx,
            ))
            .when_some(selected_workspace, |d, workspace| {
                d.child(self.nav_row(
                    "nav-workspace-settings",
                    IconName::Settings,
                    "Settings",
                    OpenTarget::WorkspaceSettings { workspace },
                    cx,
                ))
                .child(
                    div()
                        .px_3()
                        .pt_2()
                        .pb_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("REPOSITORIES"),
                )
                .children(
                    repos
                        .iter()
                        .map(|(p, name)| self.repo_row(*p, name.clone(), cx))
                        .collect::<Vec<_>>(),
                )
            })
            .when_some(
                selected_project.filter(|_| repos.is_empty()),
                |d, project| {
                    d.child(self.nav_row(
                        "nav-graph",
                        IconName::GitGraph,
                        "Graph",
                        OpenTarget::History { project },
                        cx,
                    ))
                    .child(self.nav_row(
                        "nav-stats",
                        IconName::ChartColumn,
                        "Stats",
                        OpenTarget::Stats { project },
                        cx,
                    ))
                    .child(self.nav_row(
                        "nav-settings",
                        IconName::Settings,
                        "Settings",
                        OpenTarget::ProjectSettings { project },
                        cx,
                    ))
                },
            );

        let mut list = div()
            .id("tasks-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("TASKS ({})", tasks.len())),
            );
        if tasks.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No tasks yet"),
            );
        }
        for t in tasks {
            let tid = t.id;
            let sel = shown_thread == Some(tid);
            let time = model
                .read(cx)
                .run_time(tid)
                .map(|(secs, _)| crate::run_clock::fmt_duration(secs));
            // Agent and model under the title, aligned with it.
            let mut who = match &t.repo {
                Some(repo) => format!("{repo} \u{b7} {}", t.agent),
                None => t.agent.clone(),
            };
            if let Some(model) = &t.model {
                who.push_str(" \u{b7} ");
                who.push_str(model);
            }
            list = list.child(
                div()
                    .id(SharedString::from(format!("task-{tid}")))
                    .flex()
                    .flex_col()
                    .px_3()
                    .py_0p5()
                    .cursor_pointer()
                    .when(sel, |d| d.bg(selection_bg(&theme)))
                    .when(!sel, |d| d.hover(|d| d.bg(theme.list_active.opacity(0.5))))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.model.update(cx, |m, cx| m.select_task(Some(tid), cx));
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(state_color(t.state, cx)),
                            )
                            .child(crate::format::number_pill(format!("#{}", t.number), &theme))
                            .child(div().flex_1().min_w_0().truncate().text_sm().child(t.title))
                            .when_some(time, |d, time| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(time),
                                )
                            }),
                    )
                    .child(
                        div()
                            .pl(px(16.))
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(who),
                    ),
            );
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(switcher)
            .when_some(self.error.clone(), |d, e| {
                d.child(div().px_3().pb_1().text_xs().text_color(theme.red).child(e))
            })
            .child(nav)
            .child(list)
    }
}

impl Render for ProjectsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Side docks sit on the lighter panel surface, as in Zed.
        let body = self.render_body(cx);
        div().size_full().bg(cx.theme().sidebar).child(body)
    }
}
