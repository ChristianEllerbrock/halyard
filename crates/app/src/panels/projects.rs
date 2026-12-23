//! Left dock panel: the selected project or workspace (a switcher to change or add one), its
//! Board, Graph, Stats and Settings, and its tasks.

use crate::format::selection_bg;
use crate::results::{Kind, Topic, topics};
use crate::state::{AppModel, CenterView, ModelEvent, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _,
};
use orch_core::model::{ProjectId, Scope, TaskId, TaskState};
use orch_git::{Branches, SwitchTo};
use std::collections::{HashMap, HashSet};

const MAX_TASKS: usize = 30;
const MAX_TITLE: usize = 40;

/// A project or workspace in the switcher, with what goes on in it at the right: its tasks
/// keep running while another one is shown.
fn scope_item(name: String, scope: Scope) -> PopupMenuItem {
    let label = name.clone();
    PopupMenuItem::element(move |_, cx| {
        let activity = AppModel::global(cx).read(cx).scope_activity(scope);
        div()
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .child(name.clone())
            .children(activity.map(|text| {
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(text)
            }))
    })
    .accessibility_label(label)
}

#[allow(dead_code)]
pub struct ProjectsPanel {
    model: Entity<AppModel>,
    error: Option<String>,
    /// The branches of the projects in the sidebar, read every few seconds.
    branches: HashMap<ProjectId, Branches>,
    /// The topics of the research projects in the sidebar, read with the branches.
    results: HashMap<ProjectId, Vec<Topic>>,
    /// Topics whose files are folded away.
    folded: HashSet<(ProjectId, String)>,
    reading_results: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl ProjectsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| {
            if matches!(
                ev,
                ModelEvent::RepoChanged(_)
                    | ModelEvent::SelectionChanged
                    | ModelEvent::ProjectsChanged
            ) {
                this.read_branches(cx);
                this.read_results(cx);
            }
            if !matches!(ev, ModelEvent::Agent(_)) {
                cx.notify();
            }
        })
        .detach();
        // Branches also change outside Halyard.
        cx.spawn(async move |this, cx| {
            while this
                .update(cx, |this, cx| {
                    this.read_branches(cx);
                    this.read_results(cx);
                })
                .is_ok()
            {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(5))
                    .await;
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
            branches: HashMap::new(),
            results: HashMap::new(),
            folded: HashSet::new(),
            reading_results: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn read_branches(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let projects = m.scope().map(|s| m.scope_projects(s)).unwrap_or_default();
        for p in projects {
            let read = m.branches_async(p);
            cx.spawn(async move |this, cx| {
                let res = read.await;
                let _ = this.update(cx, |this, cx| {
                    let before = this.branches.get(&p).cloned();
                    match res {
                        Ok(b) => this.branches.insert(p, b),
                        Err(_) => this.branches.remove(&p),
                    };
                    if this.branches.get(&p) != before.as_ref() {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn read_results(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let roots: Vec<_> = m
            .scope()
            .map(|s| m.scope_projects(s))
            .unwrap_or_default()
            .into_iter()
            .filter(|p| m.research(*p))
            .filter_map(|p| Some((p, m.project_root(p)?)))
            .collect();
        let read = cx.background_executor().spawn(async move {
            roots
                .into_iter()
                .map(|(p, root)| (p, topics(&root)))
                .collect::<HashMap<_, _>>()
        });
        // A newer read replaces this one.
        self.reading_results = Some(cx.spawn(async move |this, cx| {
            let results = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.results != results {
                    this.results = results;
                    cx.notify();
                }
            });
        }));
    }

    /// The topics of the research projects shown, each with its files.
    fn results_list(
        &self,
        projects: &[(ProjectId, Option<String>)],
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let theme = cx.theme().clone();
        let shown: Vec<_> = projects
            .iter()
            .filter_map(|(p, repo)| Some((*p, repo, self.results.get(p)?)))
            .collect();
        if shown.is_empty() {
            return None;
        }
        let count: usize = shown.iter().map(|(_, _, topics)| topics.len()).sum();
        let mut list = div().flex().flex_col().pb_2().child(
            div()
                .px_3()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("RESULTS ({count})")),
        );
        if count == 0 {
            list = list.child(
                div()
                    .px_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("None yet. They appear once their tasks are merged."),
            );
        }
        for (project, repo, topics) in shown {
            for topic in topics {
                let key = (project, topic.name.clone());
                let folded = self.folded.contains(&key);
                list = list.child(
                    div()
                        .id(SharedString::from(format!(
                            "topic-{project}-{}",
                            topic.name
                        )))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_3()
                        .py_0p5()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.list_active.opacity(0.5)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if !this.folded.remove(&key) {
                                this.folded.insert(key.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            Icon::new(if folded {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .xsmall()
                            .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(topic.name.clone()),
                        )
                        .children(repo.clone().map(|repo| {
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(repo)
                        })),
                );
                if folded {
                    continue;
                }
                for file in &topic.files {
                    let target = OpenTarget::File {
                        project,
                        path: file.path.clone(),
                        rev: None,
                    };
                    let active = self.model.read(cx).shows(&target);
                    let icon = match file.kind {
                        Kind::Report => IconName::FileText,
                        Kind::Data => IconName::Table,
                        Kind::Sources => IconName::List,
                        Kind::Question => IconName::StickyNote,
                    };
                    list = list.child(
                        div()
                            .id(SharedString::from(format!(
                                "result-{project}-{}",
                                file.path
                            )))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .pl(zpx(30.))
                            .pr_3()
                            .py_0p5()
                            .cursor_pointer()
                            .when(active, |d| d.bg(selection_bg(&theme)))
                            .when(!active, |d| {
                                d.hover(|d| d.bg(theme.list_active.opacity(0.5)))
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let t = target.clone();
                                this.model.update(cx, |m, cx| m.open_rendered(t, cx));
                            }))
                            .child(Icon::new(icon).xsmall().text_color(theme.muted_foreground))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(file.label.clone()),
                            ),
                    );
                }
            }
        }
        Some(list)
    }

    /// "New branch…": it starts at the current commit and is checked out at once.
    fn ask_new_branch(&mut self, project: ProjectId, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.branches.get(&project).and_then(|b| b.current.clone());
        let name =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name, e.g. feature/search"));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let intro = match &from {
                Some(b) => format!(
                    "It starts from {b} and is checked out in the project folder. New tasks \
                     start from it and are merged into it."
                ),
                None => "It starts from the current commit and is checked out in the project \
                         folder. New tasks start from it and are merged into it."
                    .to_string(),
            };
            let value = name.clone();
            alert
                .title("New branch")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .text_sm()
                        .child(intro)
                        .child(Input::new(&name)),
                )
                .show_cancel(true)
                .ok_text("Create branch")
                .on_ok(move |_, _, cx| {
                    let name = value.read(cx).value().trim().to_string();
                    if name.is_empty() {
                        return false;
                    }
                    AppModel::global(cx).update(cx, |m, cx| {
                        m.switch_branch(project, SwitchTo::New(name), cx)
                    });
                    true
                })
        });
    }

    /// The branch the project folder is on, with a menu to switch it, and a hint when
    /// unfinished tasks belong to another one.
    fn branch_row(
        &self,
        project: ProjectId,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let branches = self.branches.get(&project)?.clone();
        let theme = cx.theme().clone();
        let (others, base) = self
            .model
            .read(cx)
            .tasks_on_other_branches(project, branches.current.as_deref());
        let hint = (others > 0).then(|| {
            format!(
                "{others} open {} to {}",
                if others == 1 {
                    "task belongs"
                } else {
                    "tasks belong"
                },
                base.unwrap_or_else(|| "other branches".into())
            )
        });
        let switching = self.model.read(cx).switching();
        let label = if switching == Some(project) {
            "Switching\u{2026}".to_string()
        } else {
            branches
                .current
                .clone()
                .unwrap_or_else(|| "no branch checked out".into())
        };
        let error = switch_error_note(project, "sidebar", cx);
        let this = cx.entity().downgrade();
        let button = Button::new(SharedString::from(format!("branch-{project}")))
            .ghost()
            .small()
            .w_full()
            .disabled(switching.is_some())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::GitBranch)
                            .xsmall()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .child(label),
                    ),
            )
            .dropdown_caret(true)
            .tooltip("Switch the branch the orchestrator works on")
            .dropdown_menu(move |menu, _, _| {
                let item = |name: &str, to: Option<SwitchTo>| {
                    PopupMenuItem::new(name.to_string())
                        .checked(to.is_none())
                        .on_click(move |_, _, cx| {
                            if let Some(to) = to.clone() {
                                AppModel::global(cx)
                                    .update(cx, |m, cx| m.switch_branch(project, to, cx));
                            }
                        })
                };
                let new = this.clone();
                let mut menu = menu.scrollable(true).item(
                    PopupMenuItem::new("New branch\u{2026}")
                        .icon(IconName::Plus)
                        .on_click(move |_, window, cx| {
                            let _ =
                                new.update(cx, |this, cx| this.ask_new_branch(project, window, cx));
                        }),
                );
                menu = menu.separator();
                for b in branches.local.iter().filter(|b| !is_task_branch(b)) {
                    let to =
                        (branches.current.as_ref() != Some(b)).then(|| SwitchTo::Local(b.clone()));
                    menu = menu.item(item(b, to));
                }
                let remote: Vec<_> = branches
                    .remote
                    .iter()
                    .filter(|b| !b.split_once('/').is_some_and(|(_, b)| is_task_branch(b)))
                    .collect();
                if !remote.is_empty() {
                    menu = menu.separator().label("Only on the remote");
                }
                for b in remote {
                    menu = menu.item(item(b, Some(SwitchTo::Remote(b.clone()))));
                }
                menu
            });
        Some(
            div()
                .flex()
                .flex_col()
                .child(button)
                .children(error.map(|e| div().px_2().pb_1().child(e)))
                .when_some(hint, |d, hint| {
                    d.child(
                        div()
                            .px_2()
                            .pb_1()
                            .text_xs()
                            .text_color(theme.warning)
                            .child(hint),
                    )
                }),
        )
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

/// Why the last branch switch or reset of `project` failed, with a button to dismiss it.
pub(super) fn switch_error_note(
    project: ProjectId,
    place: &'static str,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let error = AppModel::global(cx).read(cx).switch_error(project)?;
    Some(
        div()
            .text_xs()
            .text_color(cx.theme().red)
            .child(error)
            .child(
                div().flex().child(
                    Button::new(SharedString::from(format!(
                        "switch-error-{place}-{project}"
                    )))
                    .ghost()
                    .xsmall()
                    .label("Dismiss")
                    .on_click(|_, _, cx| {
                        AppModel::global(cx).update(cx, |m, cx| m.dismiss_switch_error(cx))
                    }),
                ),
            ),
    )
}

/// Task branches are Halyard's own; nobody works on one directly.
pub(super) fn is_task_branch(name: &str) -> bool {
    name.starts_with("halyard/")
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
                    .rounded(zpx(4.))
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
                            scope_item(name.clone(), pid.into())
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
                            scope_item(name.clone(), id)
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

        let branch = selected_project
            .filter(|_| selected_workspace.is_none())
            .and_then(|p| self.branch_row(p, cx))
            .map(|row| div().px_2().pb_1().child(row));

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
                        .map(|(p, name)| {
                            div().child(self.repo_row(*p, name.clone(), cx)).children(
                                self.branch_row(*p, cx)
                                    .map(|row| div().pl_6().pr_2().child(row)),
                            )
                        })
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

        let researched: Vec<(ProjectId, Option<String>)> = scope
            .map(|s| model.read(cx).scope_projects(s))
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p, model.read(cx).repo_name(p)))
            .collect();
        let results = self.results_list(&researched, cx);
        let mut list = div()
            .id("tasks-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .children(results)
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
                                    .size(zpx(8.))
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
                            .pl(zpx(16.))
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
            .children(branch)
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
