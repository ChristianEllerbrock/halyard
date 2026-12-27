//! The Projects view, a column beside the rail that the rail's "Projects" opens and closes:
//! a card for each workspace and project, those with something going on first. The selected
//! card holds its branch or repositories, research results and tasks. It is part of the
//! window, not a dock panel: `Workspace` draws it and it is not in the saved layout.

use crate::format::selection_bg;
use crate::panels::activity_line;
use crate::results::{Kind, Topic, topics};
use crate::state::{AppModel, CenterView, Lane, ModelEvent, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, DragMoveEvent, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _,
};
use orch_core::model::{ProjectId, Scope, TaskId, TaskState, WorkspaceId};
use orch_git::{Branches, SwitchTo};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

/// Settings key for the width, as it is at 100 % zoom.
const WIDTH_KEY: &str = "view.projects_width";
const WIDTH: f32 = 320.;
const MIN_WIDTH: f32 = 240.;
const MAX_WIDTH: f32 = 520.;
/// The task groups a card lists, in their order; the Board shows the others.
const LANES: [Lane; 2] = [Lane::Working, Lane::NeedsYou];

// Card colors, as opacities of the text color, which works in dark and light themes.
// `theme.border` and `list_active` are too close to the panel to show a card or a hover.
const CARD_FILL: f32 = 0.06;
const CARD_BORDER: f32 = 0.18;
const CARD_DIVIDER: f32 = 0.12;
const CARD_HOVER_FILL: f32 = 0.10;
const CARD_HOVER_BORDER: f32 = 0.30;
/// A row under the pointer in the selected card, on top of its fill.
const ROW_HOVER: f32 = 0.06;

/// The cards in their order: workspaces first, then projects.
fn card_order(workspaces: &[WorkspaceId], projects: &[ProjectId]) -> Vec<Scope> {
    let workspaces = workspaces.iter().copied().map(Scope::Workspace);
    workspaces
        .chain(projects.iter().copied().map(Scope::Project))
        .collect()
}

/// Whether a card belongs under "Active": it is the selected one, its orchestrator runs, or
/// one of its tasks is worked on or waits for the user.
fn is_active(selected: bool, orchestrator: bool, lanes: &[Lane]) -> bool {
    selected
        || orchestrator
        || lanes
            .iter()
            .any(|l| *l == Lane::Working || l.waits_for_user())
}

/// The groups "Active" and "Other", each in the order given.
fn split_active(cards: Vec<Scope>, active: impl Fn(Scope) -> bool) -> (Vec<Scope>, Vec<Scope>) {
    cards.into_iter().partition(|s| active(*s))
}

/// The tasks of a lane, as a card lists them.
#[derive(Debug, PartialEq)]
struct LaneTasks<T> {
    lane: Lane,
    /// Newest first.
    tasks: Vec<T>,
}

/// `tasks`, oldest first, by the lanes a card lists. Empty lanes are left out.
fn by_lane<T: Copy>(tasks: &[(T, Lane)]) -> Vec<LaneTasks<T>> {
    LANES
        .iter()
        .filter_map(|&lane| {
            let tasks: Vec<T> = tasks
                .iter()
                .rev()
                .filter(|(_, l)| *l == lane)
                .map(|(t, _)| *t)
                .collect();
            (!tasks.is_empty()).then_some(LaneTasks { lane, tasks })
        })
        .collect()
}

/// What a single project's repository row says: its folder's name.
fn repo_folder(root: &Path, project: &str) -> String {
    root.file_name()
        .map_or_else(|| project.to_string(), |f| f.to_string_lossy().into_owned())
}

/// The stored width, or the default; always within the limits.
fn parse_width(setting: Option<&str>) -> f32 {
    setting
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|w| w.is_finite())
        .map_or(WIDTH, |w| w.clamp(MIN_WIDTH, MAX_WIDTH))
}

/// A repository in a card that is not selected.
fn plain_repo_row(name: &str, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px(zpx(10.))
        .py_0p5()
        .child(avatar(name, 16., true, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .child(name.to_string()),
        )
}

/// The rounded square with a project's or workspace's first letter, or the small round one
/// of a repository in a workspace.
fn avatar(name: &str, size: f32, round: bool, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let letter: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    div()
        .flex_none()
        .size(zpx(size))
        .map(|d| {
            if round {
                d.rounded_full()
            } else {
                d.rounded(zpx(8.))
            }
        })
        .flex()
        .items_center()
        .justify_center()
        .bg(crate::format::agent_color(name, theme))
        .text_color(theme.background)
        .text_size(zpx(size / 2.))
        .font_weight(FontWeight::BOLD)
        .child(letter)
}

pub struct ProjectsView {
    model: Entity<AppModel>,
    error: Option<String>,
    /// The branches of the selected card's projects, read every few seconds.
    branches: HashMap<ProjectId, Branches>,
    /// The topics of its research projects, read with the branches.
    results: HashMap<ProjectId, Vec<Topic>>,
    /// Topics whose files are folded away.
    folded: HashSet<(ProjectId, String)>,
    reading_results: Option<Task<()>>,
    /// What each task's agent last did, for the Working rows.
    activity: HashMap<TaskId, String>,
    /// The orchestrators that ran at the last tick; one that starts or exits says nothing.
    orchestrators: Vec<Scope>,
    /// Width at 100 % zoom.
    width: f32,
    save_width: Option<Task<()>>,
}

impl ProjectsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| {
            // Agent output is frequent: the one-second tick shows it.
            if let ModelEvent::Agent(e) = ev {
                if let Some(line) = activity_line(&e.kind) {
                    this.activity.insert(e.task_id, line);
                }
                return;
            }
            if matches!(
                ev,
                ModelEvent::RepoChanged(_)
                    | ModelEvent::SelectionChanged
                    | ModelEvent::ProjectsChanged
                    | ModelEvent::ProjectsViewToggled
            ) {
                this.read_branches(cx);
                this.read_results(cx);
            }
            cx.notify();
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
                cx.background_executor().timer(Duration::from_secs(5)).await;
            }
        })
        .detach();
        // While a task works, its time counts up: redraw once a second.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let width = parse_width(model.read(cx).setting(WIDTH_KEY).as_deref());
        Self {
            model,
            error: None,
            branches: HashMap::new(),
            results: HashMap::new(),
            folded: HashSet::new(),
            reading_results: None,
            activity: HashMap::new(),
            orchestrators: Vec::new(),
            width,
            save_width: None,
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        if !m.projects_view_open() {
            return;
        }
        let workspaces: Vec<_> = m.workspaces().iter().map(|w| w.id).collect();
        let projects: Vec<_> = m.projects().iter().map(|p| p.id).collect();
        let orchestrators: Vec<Scope> = card_order(&workspaces, &projects)
            .into_iter()
            .filter(|s| m.orchestrator_alive(*s, cx))
            .collect();
        let busy = m
            .visible_tasks()
            .iter()
            .any(|t| t.state == TaskState::Running);
        if busy || orchestrators != self.orchestrators {
            self.orchestrators = orchestrators;
            cx.notify();
        }
    }

    /// Drag of the right edge; `width` is at 100 % zoom. Saved once the drag rests.
    fn resize(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = width.clamp(MIN_WIDTH, MAX_WIDTH).round();
        if width == self.width {
            return;
        }
        self.width = width;
        self.save_width = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                let value = this.width.to_string();
                if let Err(e) = this.model.read(cx).set_setting(WIDTH_KEY, Some(&value)) {
                    tracing::warn!("width of the Projects view not saved: {e:#}");
                }
            });
        }));
        cx.notify();
    }

    fn read_branches(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        if !m.projects_view_open() {
            return;
        }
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
        if !m.projects_view_open() {
            return;
        }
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
        let mut list = div().flex().flex_col().child(
            div()
                .px(zpx(10.))
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("RESULTS ({count})")),
        );
        if count == 0 {
            list = list.child(
                div()
                    .px(zpx(10.))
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
                        .px(zpx(10.))
                        .py_0p5()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.foreground.opacity(ROW_HOVER)))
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
                            .pl(zpx(28.))
                            .pr(zpx(10.))
                            .py_0p5()
                            .cursor_pointer()
                            .when(active, |d| d.bg(selection_bg(&theme)))
                            .when(!active, |d| {
                                d.hover(|d| d.bg(theme.foreground.opacity(ROW_HOVER)))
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
        let error = switch_error_note(project, "projects", cx);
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
pub(crate) fn switch_error_note(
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
pub(crate) fn is_task_branch(name: &str) -> bool {
    name.starts_with("halyard/")
}

impl ProjectsView {
    /// A repository in the selected card; its name opens the Graph. With `views`, as in a
    /// workspace, buttons for its Graph, Stats and Settings, the one whose view is displayed
    /// highlighted. A single project has those on the rail.
    fn repo_row(
        &self,
        project: ProjectId,
        name: String,
        views: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let buttons = [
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
            .child(avatar(&name, 16., true, cx))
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
        for (id, icon, tip, target) in buttons.into_iter().filter(|_| views) {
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

    /// "…" on a card: what removes its project or workspace.
    fn card_menu(&self, scope: Scope, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let model = self.model.clone();
        let in_workspace = model.read(cx).selected_workspace().is_some();
        let key = match scope {
            Scope::Project(id) => format!("project-{id}"),
            Scope::Workspace(id) => format!("workspace-{id}"),
        };
        let button = Button::new(SharedString::from(format!("card-menu-{key}")))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip("More")
            .dropdown_menu(move |menu, _, _| match scope {
                Scope::Workspace(id) => menu.item(
                    PopupMenuItem::new("Delete workspace\u{2026}")
                        .icon(IconName::Trash)
                        .on_click(move |_, window, cx| {
                            crate::workspace_dialogs::ask_delete(id, window, cx)
                        }),
                ),
                Scope::Project(p) => {
                    let model = model.clone();
                    menu.item(
                        PopupMenuItem::new("Remove repo\u{2026}")
                            .icon(IconName::FolderMinus)
                            .disabled(in_workspace)
                            .on_click(move |_, _, cx| {
                                model.update(cx, |_, cx| cx.emit(ModelEvent::AskRemoveProject(p)));
                            }),
                    )
                }
            });
        // The click is the menu's, not the card's.
        div()
            .id(SharedString::from(format!("card-menu-area-{key}")))
            .flex_none()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(button)
    }

    /// The card of a project or workspace.
    fn card(&self, scope: Scope, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        let name = m.scope_name(scope)?;
        let selected = m.scope() == Some(scope);
        let activity = m.scope_activity(scope);
        let orchestrator = m.orchestrator_alive(scope, cx);
        // A workspace's repositories, or the one of a single project.
        let repos: Vec<(ProjectId, String)> = m
            .scope_projects(scope)
            .into_iter()
            .filter_map(|p| {
                let project = m.project(p)?;
                let name = match scope {
                    Scope::Workspace(_) => project.name.clone(),
                    Scope::Project(_) => repo_folder(&project.root, &project.name),
                };
                Some((p, name))
            })
            .collect();
        let id = SharedString::from(match scope {
            Scope::Project(id) => format!("card-project-{id}"),
            Scope::Workspace(id) => format!("card-workspace-{id}"),
        });

        let muted_line = |text: String| {
            div()
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let activity = activity.unwrap_or_else(|| "No active tasks".into());
        let mut spoken = format!("{name}, {activity}");
        if orchestrator {
            spoken.push_str(", orchestrator running");
        }
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(zpx(10.))
            .p(zpx(10.))
            .when(selected, |d| d.rounded_t(zpx(7.)).bg(selection_bg(&theme)))
            .child(avatar(&name, 32., false, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(muted_line(activity))
                    .when(orchestrator, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .flex_none()
                                        .size(zpx(6.))
                                        .rounded_full()
                                        .bg(theme.green),
                                )
                                .child(muted_line("orchestrator running".into()).min_w_0()),
                        )
                    }),
            )
            .child(self.card_menu(scope, cx));

        let card = div()
            .id(id)
            .flex_none()
            .flex()
            .flex_col()
            .rounded(zpx(8.))
            .bg(theme.foreground.opacity(CARD_FILL))
            .border_1()
            .border_color(if selected {
                theme.primary
            } else {
                theme.foreground.opacity(CARD_BORDER)
            })
            .child(header);
        let divider = theme.foreground.opacity(CARD_DIVIDER);
        let divided = || div().border_t_1().border_color(divider).py_1();

        if !selected {
            let model = self.model.clone();
            let hover = theme.foreground.opacity(CARD_HOVER_FILL);
            let hover_border = theme.foreground.opacity(CARD_HOVER_BORDER);
            return Some(
                card.role(Role::Button)
                    .aria_label(spoken)
                    .aria_selected(false)
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover).border_color(hover_border))
                    .on_click(move |_, _, cx| {
                        model.update(cx, |m, cx| m.select_scope(scope, cx));
                    })
                    .when(!repos.is_empty(), |d| {
                        d.child(
                            divided()
                                .children(repos.iter().map(|(_, name)| plain_repo_row(name, cx))),
                        )
                    })
                    .into_any_element(),
            );
        }

        // The selected card: its repositories with their branches, results and tasks.
        let views = matches!(scope, Scope::Workspace(_));
        let rows: Vec<_> = repos
            .iter()
            .map(|(p, name)| {
                div()
                    .child(self.repo_row(*p, name.clone(), views, cx))
                    .children(
                        self.branch_row(*p, cx)
                            .map(|row| div().pl_6().pr_2().child(row)),
                    )
            })
            .collect();
        let repositories = (!rows.is_empty()).then(|| divided().children(rows));
        let researched: Vec<(ProjectId, Option<String>)> = {
            let m = self.model.read(cx);
            m.scope_projects(scope)
                .into_iter()
                .map(|p| (p, m.repo_name(p)))
                .collect()
        };
        let results = self
            .results_list(&researched, cx)
            .map(|list| divided().child(list));
        let tasks = self.task_list(cx);
        let tasks = (!tasks.is_empty()).then(|| divided().children(tasks));
        Some(
            card.children(repositories)
                .children(results)
                .children(tasks)
                .into_any_element(),
        )
    }

    /// The selected card's working tasks and those that need the user, grouped by lane.
    fn task_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        let tasks: Vec<(TaskId, Lane)> = m
            .visible_tasks()
            .into_iter()
            .map(|t| (t.id, Lane::of(t, m)))
            .collect();
        let groups = by_lane(&tasks);
        let mut list = Vec::new();
        for group in groups {
            list.push(
                div()
                    .px(zpx(10.))
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} ({})",
                        group.lane.title().to_uppercase(),
                        group.tasks.len()
                    ))
                    .into_any_element(),
            );
            for id in group.tasks {
                list.extend(self.task_row(id, group.lane, cx));
            }
        }
        list
    }

    fn task_row(&self, tid: TaskId, lane: Lane, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        let t = m.task(tid)?;
        // A task is highlighted while its thread is the displayed tab.
        let shown = matches!(m.center_view(), Some(CenterView::Thread(s)) if *s == tid);
        let time = m
            .run_time(tid)
            .map(|(secs, _)| crate::run_clock::fmt_duration(secs));
        // Agent and model under the title, aligned with it.
        let mut who = match m.repo_name(t.project_id) {
            Some(repo) => format!("{repo} \u{b7} {}", t.agent),
            None => t.agent.clone(),
        };
        if let Some(model) = m.task_model(t) {
            who.push_str(" \u{b7} ");
            who.push_str(&model);
        }
        // What a working agent is at: its step, else what it last did.
        let now = (lane == Lane::Working).then(|| {
            m.progress(tid)
                .map(|p| p.line())
                .or_else(|| self.activity.get(&tid).cloned())
                .unwrap_or_else(|| "Starting\u{2026}".into())
        });
        let (number, state, title) = (t.number, t.state, t.title.clone());
        let below = |text: String| {
            div()
                .pl(zpx(16.))
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        Some(
            div()
                .id(SharedString::from(format!("task-{tid}")))
                .flex()
                .flex_col()
                .px(zpx(10.))
                .py_0p5()
                .cursor_pointer()
                .when(shown, |d| d.bg(selection_bg(&theme)))
                .when(!shown, |d| {
                    d.hover(|d| d.bg(theme.foreground.opacity(ROW_HOVER)))
                })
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
                                .bg(state_color(state, cx)),
                        )
                        .child(crate::format::number_pill(format!("#{number}"), &theme))
                        .child(div().flex_1().min_w_0().truncate().text_sm().child(title))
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
                .child(below(who))
                .children(now.map(below))
                .into_any_element(),
        )
    }

    /// The "+" beside the heading: what adds a repository or workspace.
    fn add_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let m = self.model.read(cx);
        // Only a single project can grow into a workspace.
        let single = m
            .selected_project()
            .filter(|_| m.selected_workspace().is_none());
        let this = cx.entity().downgrade();
        Button::new("projects-add")
            .ghost()
            .small()
            .icon(IconName::Plus)
            .tooltip("Add a repo or workspace")
            .dropdown_menu(move |menu, _, _| {
                let this = this.clone();
                menu.item(
                    PopupMenuItem::new("Add repo\u{2026}")
                        .icon(IconName::FolderPlus)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.pick_folder(cx));
                        }),
                )
                .when_some(single, |menu, p| {
                    menu.item(
                        PopupMenuItem::new("Add another repo\u{2026}")
                            .icon(IconName::Layers)
                            .on_click(move |_, window, cx| {
                                crate::workspace_dialogs::ask_grow(p, window, cx)
                            }),
                    )
                })
                .item(
                    PopupMenuItem::new("New workspace\u{2026}")
                        .icon(IconName::Layers)
                        .on_click(|_, window, cx| crate::workspace_dialogs::ask_new(window, cx)),
                )
            })
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        if m.projects().is_empty() {
            return div()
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
                .into_any_element();
        }
        let workspaces: Vec<_> = m.workspaces().iter().map(|w| w.id).collect();
        let projects: Vec<_> = m.projects().iter().map(|p| p.id).collect();
        let (active, other) = split_active(card_order(&workspaces, &projects), |s| {
            let owned = m.scope_projects(s);
            let lanes: Vec<Lane> = owned
                .iter()
                .flat_map(|p| m.tasks_of(*p))
                .map(|t| Lane::of(t, m))
                .collect();
            is_active(m.scope() == Some(s), m.orchestrator_alive(s, cx), &lanes)
        });

        let mut body = div()
            .id("projects-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pb_3()
            .overflow_y_scroll();
        for (title, cards) in [("Active", active), ("Other", other)] {
            if cards.is_empty() {
                continue;
            }
            body = body.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .px_1()
                    .pt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title)
                    .child(cards.len().to_string()),
            );
            let cards: Vec<_> = cards.into_iter().filter_map(|s| self.card(s, cx)).collect();
            body = body.children(cards);
        }
        body.into_any_element()
    }
}

/// The dragged right edge; the view under the pointer is empty, the moving edge is enough.
struct WidthDrag;

impl Render for WidthDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Render for ProjectsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let heading = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Projects"),
            )
            .child(self.add_menu(cx));
        let body = self.render_body(cx);
        // Over the view's right edge, inside it: the dock is drawn after the view.
        let handle = div()
            .id("projects-resize")
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(zpx(5.))
            .occlude()
            .cursor_col_resize()
            .on_drag(WidthDrag, |_, _, _, cx| cx.new(|_| WidthDrag));
        div()
            .relative()
            .flex_none()
            .w(zpx(self.width))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .on_drag_move(cx.listener(|this, ev: &DragMoveEvent<WidthDrag>, _, cx| {
                let x = f32::from(ev.event.position.x - ev.bounds.left());
                this.resize(x / crate::zoom::factor(), cx);
            }))
            .child(heading)
            .children(self.error.clone().map(|e| {
                div()
                    .flex_none()
                    .px_3()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.red)
                    .child(e)
            }))
            .child(body)
            .child(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_come_before_projects_in_the_order_given() {
        let (w1, w2) = (WorkspaceId::new(), WorkspaceId::new());
        let (p1, p2) = (ProjectId::new(), ProjectId::new());
        assert_eq!(
            card_order(&[w1, w2], &[p1, p2]),
            [w1.into(), w2.into(), Scope::Project(p1), Scope::Project(p2)]
        );
    }

    #[test]
    fn a_card_is_active_when_selected_running_or_busy() {
        assert!(is_active(true, false, &[]));
        assert!(is_active(false, true, &[]));
        for lane in [
            Lane::Working,
            Lane::NeedsYou,
            Lane::InReview,
            Lane::ReadyToMerge,
        ] {
            assert!(is_active(false, false, &[Lane::Done, lane]), "{lane:?}");
        }
        assert!(!is_active(false, false, &[Lane::Queued, Lane::Done]));
        assert!(!is_active(false, false, &[]));
    }

    #[test]
    fn both_groups_keep_the_order_of_the_cards() {
        let cards: Vec<Scope> = (0..4).map(|_| ProjectId::new().into()).collect();
        let (active, other) = split_active(cards.clone(), |s| s == cards[2] || s == cards[0]);
        assert_eq!(active, [cards[0], cards[2]]);
        assert_eq!(other, [cards[1], cards[3]]);
    }

    #[test]
    fn a_card_lists_working_tasks_and_those_that_need_you_newest_first() {
        let tasks = [
            (1, Lane::Queued),
            (2, Lane::NeedsYou),
            (3, Lane::Done),
            (4, Lane::Working),
            (5, Lane::ReadyToMerge),
            (6, Lane::InReview),
            (7, Lane::Working),
        ];
        assert_eq!(
            by_lane(&tasks),
            [
                LaneTasks {
                    lane: Lane::Working,
                    tasks: vec![7, 4],
                },
                LaneTasks {
                    lane: Lane::NeedsYou,
                    tasks: vec![2],
                },
            ]
        );
    }

    #[test]
    fn empty_lanes_and_those_of_the_board_are_left_out() {
        assert_eq!(
            by_lane(&[(1, Lane::NeedsYou)]),
            [LaneTasks {
                lane: Lane::NeedsYou,
                tasks: vec![1],
            }]
        );
        let elsewhere = [(1, Lane::Queued), (2, Lane::InReview), (3, Lane::Done)];
        assert!(by_lane(&elsewhere).is_empty());
    }

    #[test]
    fn a_repository_is_named_after_its_folder() {
        assert_eq!(repo_folder(Path::new("/code/shop-web"), "Shop"), "shop-web");
        assert_eq!(
            repo_folder(Path::new("/code/shop-web/"), "Shop"),
            "shop-web"
        );
        assert_eq!(repo_folder(Path::new("/"), "Shop"), "Shop");
    }

    #[test]
    fn the_stored_width_stays_within_its_limits() {
        assert_eq!(parse_width(None), WIDTH);
        assert_eq!(parse_width(Some("wide")), WIDTH);
        assert_eq!(parse_width(Some("NaN")), WIDTH);
        assert_eq!(parse_width(Some("400")), 400.);
        assert_eq!(parse_width(Some("10")), MIN_WIDTH);
        assert_eq!(parse_width(Some("9000")), MAX_WIDTH);
    }
}
