//! App-wide model shared by all panels.
//!
//! Owns the tokio runtime that drives the core (runtime, MCP servers, agent processes) and
//! mirrors projects/tasks into GPUI. Panels read from [`AppModel`] and subscribe to
//! [`ModelEvent`]s; they call its methods for actions. Core events arrive over the event bus
//! and are forwarded onto the GPUI thread.

use crate::graph_columns::GraphColumns;
use crate::notify::{Reason, Standing};
use crate::nudge::{self, Due, Ledger, Orchestrator};
use crate::panels::TerminalPanel;
use crate::review::{ACTIVE_WITHIN, Review};
use crate::run_clock::RunClock;
use crate::steps::{Progress, Steps};
use crate::subagents::Subagents;
use crate::tab_menu::CloseTabs;
use anyhow::{Context as _, Result, anyhow};
use gpui_kit::base::dock::PanelId;
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, Global, Task as Job, WeakEntity,
};
use orch_agents::adapter_for;
use orch_agents::mcp_link::{self, McpLink};
use orch_agents::models::{CLAUDE_ALIASES, claude_name};
use orch_core::bus::{BusEvent, EventBus};
use orch_core::model::{
    AgentEvent, AgentKind, AgentSpec, Difficulty, Project, ProjectId, Scope, Task, TaskId,
    TaskState, Workspace, WorkspaceId,
};
use orch_core::store::Store;
use orch_git::ResetUndo;
use orch_mcp::launcher::{
    Subject, orchestrator_request, orchestrator_spec, signal_setup, write_claude_mcp_config,
};
use orch_mcp::prompt::{Blocked, Prompt};
use orch_mcp::{McpServer, MergeApprover};
use orch_pty::{ScrollTo, SpawnOptions};
use orch_runtime::{Runtime, default_db_path, migrate_legacy_data};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// How often the reviews are looked at again while nothing else happens.
const REVIEW_LOOK: Duration = Duration::from_secs(2);
/// How often to look whether an orchestrator is to be told of a settled task.
const TELL_LOOK: Duration = Duration::from_secs(1);
/// From a message's text to its Return, so that the CLI does not take it for a paste.
const BEFORE_RETURN: Duration = Duration::from_millis(400);
/// Then the text has to show on the screen; it is looked for this many times.
const RETURN_LOOKS: u32 = 20;
const RETURN_LOOK: Duration = Duration::from_millis(100);
/// Settings key; "false" when the Projects view is closed, else unset.
const PROJECTS_VIEW_KEY: &str = "view.projects";

/// Something changed that panels may need to redraw for.
#[derive(Debug, Clone)]
pub enum ModelEvent {
    ProjectsChanged,
    TaskChanged(TaskId),
    Agent(AgentEvent),
    SelectionChanged,
    /// The user picked something the Inspector shows: bring its tab to the front, which a
    /// thread opened next to it may cover.
    ShowInspector,
    /// The orchestrator asked to merge this task; the user must approve or decline.
    MergeRequested(TaskId),
    /// A tab's title was clicked: the workspace has a tab in front report its view again.
    TabClicked(PanelId),
    /// Show something in a center tab (the workspace opens it, or selects it if open).
    Open(OpenTarget),
    /// The tab with this file shows it to be read: Markdown rendered, data as a table.
    ShowRendered(OpenTarget),
    /// Show a task's thread in a center tab, or with `beside` in the right dock, next to the
    /// Inspector.
    OpenThread {
        task: TaskId,
        beside: bool,
    },
    /// "Hand to orchestrator" on a note: the workspace tells the orchestrator to plan it.
    HandOver(TaskId),
    /// Open the threads of these tasks, as tabs next to the Board or side by side.
    OpenThreads {
        tasks: Vec<TaskId>,
        split: bool,
    },
    /// Show a diff in the single preview tab, replacing what it showed (like Zed's preview
    /// tabs). A target already open in its own tab is selected instead.
    Preview(OpenTarget),
    /// Close the center tab with this, and go back to the Graph.
    CloseTarget(OpenTarget),
    /// The project's working tree, index or commits changed through Halyard; git views
    /// reload now instead of at their next poll.
    RepoChanged(ProjectId),
    /// Credential sets, or who waits for them, changed.
    CredentialsChanged,
    /// What a task in review shows about its orchestrator changed.
    ReviewChanged,
    /// A branch switch started or ended, or its error was dismissed.
    BranchSwitch,
    /// The center tab on display changed between the Board, a Graph and anything else.
    CenterViewChanged,
    /// A tab's right-click menu: close tabs of its group.
    CloseTabs(PanelId, CloseTabs),
    /// "Remove project…" was chosen: the workspace asks for confirmation.
    AskRemoveProject(Scope),
    /// A folder to add is not a git repository: the workspace offers to initialize one.
    AskInitRepo(PathBuf),
    /// A project was removed from Halyard: its tabs close.
    ProjectRemoved(ProjectId),
    /// A workspace was deleted: its tabs close.
    WorkspaceRemoved(WorkspaceId),
    /// The Graph tabs' columns changed.
    GraphColumnsChanged,
    /// The Projects view was opened or closed.
    ProjectsViewToggled,
    /// A tab changed what it saves in the layout (e.g. a Markdown file's preview).
    TabStateChanged,
    /// "Wrap up" was clicked at the Orchestrator tab: the workspace sends the request.
    WrapUp(Scope),
    /// "Status" was clicked there: the workspace asks for a status update.
    AskStatus(Scope),
    /// The orchestrator of a project or workspace saved its handoff note: a wrap-up is done.
    HandoffSaved(Scope),
}

/// What the displayed center tab shows. Lists highlight only the row whose view this
/// is, so one highlight per list matches what the user sees in the middle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CenterView {
    /// A task's thread.
    Thread(TaskId),
    /// Board, Graph, a file, a diff or Settings.
    Target(OpenTarget),
}

/// What is selected in the History view: the uncommitted changes, a commit, or two commits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HistoryRev {
    Wip,
    Commit(String),
    /// What differs from `base` (the older one) to `to`.
    Compare {
        base: String,
        to: String,
    },
}

/// The selected History row; the inspector shows its details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSelection {
    pub project: ProjectId,
    pub rev: HistoryRev,
}

/// What a center tab shows. Equal targets share one tab. Saved with the window layout.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum OpenTarget {
    /// A project file, read-only with syntax highlighting. `path` is relative to the root.
    /// With `rev`, the file as it was in that commit instead of on disk.
    File {
        project: ProjectId,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rev: Option<String>,
    },
    /// Uncommitted changes against HEAD (staged, unstaged and untracked): one file or all.
    WorkingDiff {
        project: ProjectId,
        path: Option<String>,
    },
    /// What one commit changed: all files, or one (`old_path` is a rename's source).
    /// With `base`, what differs from that commit to `commit` instead.
    /// `title` is shown on the tab (e.g. short id + subject, or the file name).
    CommitDiff {
        project: ProjectId,
        commit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
        title: String,
        path: Option<String>,
        old_path: Option<String>,
    },
    /// A picture Halyard kept of a task (see `orch_runtime::kept`); `path` is relative to
    /// the task's folder of them.
    Kept { task: TaskId, path: String },
    /// The project's commit graph across all branches.
    History { project: ProjectId },
    /// Interactive rebase of the branch checked out onto a commit.
    Rebase { project: ProjectId, commit: String },
    /// A task's changes: its branch while in review, the merge once merged.
    TaskDiff { task: TaskId },
    /// The project's settings page.
    ProjectSettings { project: ProjectId },
    /// The project's token and cost totals.
    Stats { project: ProjectId },
    /// A workspace's settings page.
    WorkspaceSettings { workspace: WorkspaceId },
    /// A workspace's one Graph tab, whichever of its repositories it shows.
    WorkspaceHistory { workspace: WorkspaceId },
    /// A workspace's token and cost totals.
    WorkspaceStats { workspace: WorkspaceId },
    /// The board, which always shows the selected project.
    Board,
}

/// A request from the MCP server's approver, answered on the GPUI side.
struct MergeRequest {
    task: TaskId,
    reply: oneshot::Sender<bool>,
}

/// Approver that defers to the user through the UI, unless auto-merge is allowed for the task
/// (see `Runtime::merges_unasked`).
struct UiApprover {
    tx: mpsc::UnboundedSender<MergeRequest>,
    rt: Arc<Runtime>,
}

impl MergeApprover for UiApprover {
    fn approve(&self, task: &Task) -> Pin<Box<dyn std::future::Future<Output = bool> + Send>> {
        // Read at request time, so turning the setting on or off applies to the next merge.
        if self.rt.merges_unasked(task) {
            return Box::pin(async { true });
        }
        let (reply, rx) = oneshot::channel();
        let sent = self
            .tx
            .send(MergeRequest {
                task: task.id,
                reply,
            })
            .is_ok();
        Box::pin(async move { sent && rx.await.unwrap_or(false) })
    }
}

/// A live orchestrator for a project or workspace: its MCP server, kept while Halyard runs.
pub struct OrchestratorSession {
    pub server: McpServer,
    /// When the server was started (the first orchestrator start in this run of Halyard).
    pub started: chrono::DateTime<chrono::Utc>,
    /// Whether the CLI started last reports how its prompt stands.
    signals: bool,
}

pub struct AppModel {
    rt: Arc<Runtime>,
    tokio: tokio::runtime::Runtime,
    projects: Vec<Project>,
    tasks: HashMap<TaskId, Task>,
    workspaces: Vec<Workspace>,
    /// The project in focus; with a workspace selected, the one of its projects last used.
    selected_project: Option<ProjectId>,
    selected_workspace: Option<WorkspaceId>,
    selected_task: Option<TaskId>,
    selected_commit: Option<CommitSelection>,
    center_view: Option<CenterView>,
    pending_merges: HashMap<TaskId, oneshot::Sender<bool>>,
    /// Notes handed to the orchestrator in this run of Halyard.
    handed: HashSet<TaskId>,
    /// The tasks in review that their orchestrator has read since they got there.
    looked: HashSet<TaskId>,
    /// The settled tasks that their orchestrator is to be told of, or was.
    settled: Ledger,
    approvals: mpsc::UnboundedSender<MergeRequest>,
    orchestrators: HashMap<Scope, OrchestratorSession>,
    /// The orchestrators' terminals (owned by the main window).
    terminals: HashMap<Scope, WeakEntity<TerminalPanel>>,
    /// How long each task's agent has worked.
    clocks: HashMap<TaskId, RunClock>,
    steps: HashMap<TaskId, Steps>,
    subagents: HashMap<TaskId, Subagents>,
    /// The Graph tabs' columns (shared, saved in the settings table).
    graph_columns: GraphColumns,
    wrap_lines: bool,
    /// Whether the Projects view beside the rail is open.
    projects_view_open: bool,
    /// The project whose branch is being switched.
    switching: Option<ProjectId>,
    /// Why the last switch failed, until dismissed.
    switch_error: Option<(ProjectId, String)>,
    /// The resets of this run of Halyard that can be undone, the last one at the end.
    resets: HashMap<ProjectId, Vec<ResetUndo>>,
    _save_columns: Option<gpui_kit::gpui::Task<()>>,
    /// A project that just became one with several repositories: the window turns its Graph,
    /// Stats and settings tabs into that one's.
    grown: Option<(ProjectId, WorkspaceId)>,
}

impl EventEmitter<ModelEvent> for AppModel {}

/// Global handle so any panel can reach the model: `AppModel::global(cx)`.
pub struct GlobalModel(pub Entity<AppModel>);
impl Global for GlobalModel {}

impl AppModel {
    /// Halyard quits: stop the running agents and mark their tasks as interrupted.
    pub fn shut_down(&self) {
        self.rt.shut_down();
    }

    /// Build the model, load persisted projects/tasks and start the bus bridge.
    pub fn init(cx: &mut App) -> Result<Entity<AppModel>> {
        let tokio = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("orch-core")
            .build()?;
        let agents = orch_agents::config::load(&orch_agents::config::default_config_path())
            .context("loading agents.toml")?;
        if let Err(e) = migrate_legacy_data() {
            eprintln!("halyard: could not copy data from the old location: {e}");
        }
        let store = Arc::new(Store::open(&default_db_path()).context("opening database")?);
        let rt = Runtime::new(store.clone(), EventBus::default(), agents);
        if let Err(e) = rt.recover(&default_db_path().with_file_name("run")) {
            tracing::error!("checking for interrupted tasks failed: {e:#}");
        }
        rt.take_over_workspace_settings();

        if let Err(e) = tokio.block_on(rt.serve_credentials()) {
            tracing::error!("workers can't use credentials: {e:#}");
        }

        let projects = store.list_projects()?;
        let workspaces = store.list_workspaces()?;
        let mut tasks = HashMap::new();
        let mut clocks: HashMap<TaskId, RunClock> = HashMap::new();
        let mut steps: HashMap<TaskId, Steps> = HashMap::new();
        let mut subagents: HashMap<TaskId, Subagents> = HashMap::new();
        for p in &projects {
            for t in store.list_tasks(p.id)? {
                let clock = clocks.entry(t.id).or_default();
                for e in rt.events(t.id, None).unwrap_or_default() {
                    clock.push(&e);
                    steps.entry(t.id).or_default().push(&e.kind);
                    subagents.entry(t.id).or_default().push(&e.kind);
                }
                tasks.insert(t.id, t);
            }
        }

        // Core → GPUI bridge. tokio mpsc receivers can be awaited on any executor.
        let (bus_tx, mut bus_rx) = mpsc::unbounded_channel::<BusEvent>();
        let mut sub = rt.bus().subscribe();
        tokio.spawn(async move {
            loop {
                match sub.recv().await {
                    Ok(ev) => {
                        if bus_tx.send(ev).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
        let (approvals, mut approval_rx) = mpsc::unbounded_channel::<MergeRequest>();

        let selected_project = projects.first().map(|p| p.id);
        let wrap_lines = crate::wrap::parse(rt.setting(crate::wrap::KEY).as_deref());
        // Open on a first start.
        let projects_view_open = rt.setting(PROJECTS_VIEW_KEY).as_deref() != Some("false");
        let graph_columns =
            GraphColumns::from_json(rt.setting(crate::graph_columns::KEY).as_deref());
        let model = cx.new(|_| AppModel {
            rt,
            tokio,
            projects,
            tasks,
            workspaces,
            selected_project,
            selected_workspace: None,
            selected_task: None,
            selected_commit: None,
            center_view: None,
            pending_merges: HashMap::new(),
            handed: HashSet::new(),
            looked: HashSet::new(),
            settled: Ledger::default(),
            approvals,
            orchestrators: HashMap::new(),
            terminals: HashMap::new(),
            clocks,
            steps,
            subagents,
            graph_columns,
            wrap_lines,
            projects_view_open,
            switching: None,
            switch_error: None,
            resets: HashMap::new(),
            _save_columns: None,
            grown: None,
        });
        model.update(cx, |m, _| m.keep_selection_home());

        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while let Some(ev) = bus_rx.recv().await {
                if weak.update(cx, |m, cx| m.apply_bus_event(ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while let Some(req) = approval_rx.recv().await {
                let ok = weak.update(cx, |m, cx| {
                    m.pending_merges.insert(req.task, req.reply);
                    cx.emit(ModelEvent::MergeRequested(req.task));
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();

        // An orchestrator falls idle or exits without saying so.
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            let mut shown = HashMap::new();
            loop {
                cx.background_executor().timer(REVIEW_LOOK).await;
                let looked = weak.update(cx, |m, cx| {
                    let now = m.reviews(cx);
                    if now != shown {
                        shown = now;
                        cx.emit(ModelEvent::ReviewChanged);
                        cx.notify();
                    }
                });
                if looked.is_err() {
                    break;
                }
            }
        })
        .detach();

        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(TELL_LOOK).await;
                if weak.update(cx, |m, cx| m.tell_orchestrators(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Learn what claude calls its models, for the tasks that name one by its alias.
        for agent in model.read(cx).agents() {
            if agent.kind != AgentKind::Claude {
                continue;
            }
            let job = model.read(cx).models_async(agent.name);
            let weak = model.downgrade();
            cx.spawn(async move |cx| {
                if job.await.is_ok() {
                    let _ = weak.update(cx, |_, cx| cx.notify());
                }
            })
            .detach();
        }

        cx.set_global(GlobalModel(model.clone()));
        Ok(model)
    }

    pub fn global(cx: &App) -> Entity<AppModel> {
        cx.global::<GlobalModel>().0.clone()
    }

    /// Have `report` report a center view as if it had just been displayed: also the view
    /// that is the reported one already then selects its task. A `report` that reports
    /// nothing leaves things as they were.
    pub fn report_anew(cx: &mut App, report: impl FnOnce(&mut App)) {
        let model = Self::global(cx);
        let before = model.update(cx, |m, _| m.center_view.take());
        report(cx);
        model.update(cx, |m, _| {
            if m.center_view.is_none() {
                m.center_view = before;
            }
        });
    }

    /// For a center panel's `set_active` / `on_removed`: report what it shows.
    /// For a panel whose saved state changed: save the layout soon.
    pub fn tab_state_changed(cx: &mut App) {
        Self::global(cx).update(cx, |_, cx| cx.emit(ModelEvent::TabStateChanged));
    }

    pub fn report_view(view: CenterView, shown: bool, cx: &mut App) {
        Self::global(cx).update(cx, |m, cx| m.set_center_view(view, shown, cx));
    }

    fn apply_bus_event(&mut self, ev: BusEvent, cx: &mut Context<Self>) {
        match ev {
            BusEvent::ProjectChanged(p) => {
                match self.projects.iter_mut().find(|x| x.id == p.id) {
                    Some(x) => *x = p,
                    None => self.projects.push(p),
                }
                cx.emit(ModelEvent::ProjectsChanged);
            }
            BusEvent::ProjectRemoved(id) => self.forget_projects(&[id], cx),
            BusEvent::WorkspaceChanged(w) => self.put_workspace(w, cx),
            BusEvent::WorkspaceRemoved(id) => self.forget_workspace(id, cx),
            BusEvent::TaskChanged(t) => {
                let id = t.id;
                // A next review starts anew.
                if t.state != TaskState::Review {
                    self.looked.remove(&id);
                }
                let before = self.tasks.get(&id).map(|t| t.state);
                self.settled.changed(id, before, t.state);
                self.tasks.insert(id, t);
                cx.emit(ModelEvent::TaskChanged(id));
            }
            BusEvent::NoteDeleted(id) => {
                self.tasks.remove(&id);
                self.handed.remove(&id);
                if self.selected_task == Some(id) {
                    self.selected_task = None;
                    cx.emit(ModelEvent::SelectionChanged);
                }
                cx.emit(ModelEvent::TaskChanged(id));
            }
            BusEvent::TaskLookedAt(id) => {
                if self.looked.insert(id) {
                    cx.emit(ModelEvent::ReviewChanged);
                }
            }
            BusEvent::TaskSeen(id) => self.settled.seen(id),
            BusEvent::Agent(e) => {
                self.clocks.entry(e.task_id).or_default().push(&e);
                self.steps.entry(e.task_id).or_default().push(&e.kind);
                self.subagents.entry(e.task_id).or_default().push(&e.kind);
                cx.emit(ModelEvent::Agent(e))
            }
            BusEvent::MergeRequested { task_id } => cx.emit(ModelEvent::MergeRequested(task_id)),
            BusEvent::CredentialsChanged => cx.emit(ModelEvent::CredentialsChanged),
            BusEvent::HandoffSaved(scope) => {
                cx.emit(ModelEvent::HandoffSaved(scope));
                cx.notify();
            }
        }
        cx.notify();
    }

    // ----- reads -----

    pub fn runtime(&self) -> &Arc<Runtime> {
        &self.rt
    }

    pub fn agents(&self) -> Vec<AgentSpec> {
        self.rt.agents()
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn project(&self, id: ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// How many tasks' agents are working right now, in all projects.
    pub fn working(&self) -> usize {
        let running = |t: &&Task| t.state == TaskState::Running;
        self.tasks.values().filter(running).count()
    }

    /// What goes on in a project or workspace, for its card in the Projects view: "1 working · 2 waiting".
    pub fn scope_activity(&self, scope: Scope, cx: &App) -> Option<String> {
        let projects = self.scope_projects(scope);
        let tasks = self.tasks.values();
        let standing = tasks
            .filter(|t| projects.contains(&t.project_id))
            .map(|t| (Lane::of(t, self), self.review(t, cx)));
        activity(standing)
    }

    /// How many of the visible tasks wait for the user, for the badge on the rail's Board.
    pub fn waiting_tasks(&self, cx: &App) -> usize {
        let tasks = self.visible_tasks().into_iter();
        waiting(tasks.map(|t| (Lane::of(t, self), self.review(t, cx))))
    }

    /// As [`AppModel::waiting_tasks`], but of all projects: every task that waits for the
    /// user, with why, and those in review that may come to. Oldest first.
    pub fn standing(&self, cx: &App) -> Vec<Standing> {
        let mut tasks: Vec<&Task> = self.tasks.values().collect();
        tasks.sort_by_key(|t| t.created_at);
        tasks
            .into_iter()
            .filter_map(|t| {
                let in_review = t.state == TaskState::Review;
                let reason =
                    waits(Lane::of(t, self), self.review(t, cx)).then(|| self.reason_to_wait(t));
                if reason.is_none() && !in_review {
                    return None;
                }
                let scope = self.task_scope(t);
                Some(Standing {
                    task: t.id,
                    scope,
                    reason,
                    in_review,
                    label: self.label_in(t, scope),
                    title: t.title.clone(),
                })
            })
            .collect()
    }

    /// Why a task that waits for the user does, as [`Lane::of`] ranks it.
    fn reason_to_wait(&self, task: &Task) -> Reason {
        let asks = self.credential_request(task.id).is_some();
        if asks && task.state == TaskState::Running {
            Reason::Credentials
        } else if self.merge_pending(task.id) {
            Reason::Merge
        } else if task.state == TaskState::Failed {
            Reason::Failed
        } else if asks {
            Reason::Credentials
        } else {
            Reason::Review
        }
    }

    /// How a task in review stands with its orchestrator; `None` for any other task, and for
    /// one that needs the user anyway, for credentials. A failed task has one only while its
    /// orchestrator is being told of it, or was and is active.
    pub fn review(&self, task: &Task, cx: &App) -> Option<Review> {
        if self.credential_request(task.id).is_some() {
            return None;
        }
        let scope = self.task_scope(task);
        match task.state {
            TaskState::Review => {
                let review = Review::of(
                    self.orchestrator_quiet(scope, cx),
                    self.looked.contains(&task.id),
                );
                let told_soon = review == Review::Idle && self.is_to_be_told(task, scope, cx);
                Some(if told_soon { Review::Queued } else { review })
            }
            TaskState::Failed => {
                let sees_to_it = || {
                    self.settled.was_told(task.id)
                        && self
                            .orchestrator_quiet(scope, cx)
                            .is_some_and(|quiet| quiet < ACTIVE_WITHIN)
                };
                (self.is_to_be_told(task, scope, cx) || sees_to_it()).then_some(Review::Queued)
            }
            _ => None,
        }
    }

    /// Whether the orchestrator gets a message about the task in a moment.
    fn is_to_be_told(&self, task: &Task, scope: Scope, cx: &App) -> bool {
        self.settled.due(task.id).is_some()
            && self
                .orchestrator(scope, cx)
                .is_some_and(|o| o.can_be_told())
    }

    /// "#12", in a scope with several repositories "backend #12".
    fn label_in(&self, task: &Task, scope: Scope) -> String {
        let repo = self
            .project(task.project_id)
            .filter(|_| self.several(scope))
            .map(|p| p.name.clone());
        numbered(task.number, repo)
    }

    fn reviews(&self, cx: &App) -> HashMap<TaskId, Review> {
        self.tasks
            .values()
            .filter_map(|t| Some((t.id, self.review(t, cx)?)))
            .collect()
    }

    /// The scope whose orchestrator a task is up to (as `Runtime::settings_scope`, without
    /// reading the database).
    fn task_scope(&self, task: &Task) -> Scope {
        home_of(task.project_id, &self.workspaces, task.workspace_id)
            .map_or(Scope::Project(task.project_id), Scope::Workspace)
    }

    /// Tasks of a project, oldest first.
    pub fn tasks_of(&self, project: ProjectId) -> Vec<&Task> {
        let mut v: Vec<&Task> = self
            .tasks
            .values()
            .filter(|t| t.project_id == project)
            .collect();
        v.sort_by_key(|t| t.created_at);
        v
    }

    /// The task behind a `halyard/<short>` branch or a "[halyard task <short>]" commit.
    pub fn task_by_short(&self, project: ProjectId, short: &str) -> Option<&Task> {
        self.tasks
            .values()
            .find(|t| t.project_id == project && t.id.short() == short)
    }

    /// The task a branch name belongs to (`halyard/<short>`).
    pub fn task_for_branch(&self, project: ProjectId, branch: &str) -> Option<&Task> {
        self.task_by_short(project, branch.strip_prefix("halyard/")?)
    }

    /// The task that made a commit, from the "[halyard task <short>]" marker in its subject.
    pub fn task_for_commit_subject(&self, project: ProjectId, subject: &str) -> Option<&Task> {
        let rest = subject.rsplit_once("[halyard task ")?.1;
        self.task_by_short(project, rest.strip_suffix(']')?)
    }

    pub fn task(&self, id: TaskId) -> Option<&Task> {
        self.tasks.get(&id)
    }

    /// Persisted agent events of a task (for thread views; new ones arrive as ModelEvent::Agent).
    /// Seconds the task's agent has worked over all its runs (counting up while it works),
    /// with the number of finished runs; `None` before it ever started.
    pub fn run_time(&self, task: TaskId) -> Option<(i64, u32)> {
        let clock = self.clocks.get(&task).filter(|c| c.started())?;
        let running = self
            .task(task)
            .is_some_and(|t| t.state == TaskState::Running);
        Some((clock.seconds(running, chrono::Utc::now()), clock.runs()))
    }

    /// The step the task's agent last said it is at, if it did in its latest run.
    pub fn progress(&self, task: TaskId) -> Option<&Progress> {
        self.steps.get(&task)?.now()
    }

    /// What the sub-agents working for the task's agent are for, as far as its CLI tells.
    pub fn subagents(&self, task: TaskId) -> Vec<&str> {
        self.subagents
            .get(&task)
            .map(|s| s.working())
            .unwrap_or_default()
    }

    /// The model a task runs on, as people know it ("Opus 5.6"): the one it was given, else the
    /// one its CLI reported. What claude reported also says which version an alias such as
    /// "opus" stood for when the task ran.
    pub fn task_model(&self, task: &Task) -> Option<String> {
        let reported = self.clocks.get(&task.id).and_then(|c| c.model());
        let alias = |m: &&str| CLAUDE_ALIASES.contains(m);
        let model = match task.model.as_deref() {
            Some(m) if alias(&m) => reported.filter(|r| claude_name(r).is_some()).or(Some(m)),
            given => given.or(reported),
        };
        model.map(|m| self.model_label(&task.agent, m))
    }

    /// What people call `model` of `agent`: "Opus 5.6" for claude's "opus".
    pub fn model_label(&self, agent: &str, model: &str) -> String {
        self.rt.model_label(agent, model)
    }

    pub fn events(&self, task: TaskId) -> Vec<AgentEvent> {
        self.rt.events(task, None).unwrap_or_default()
    }

    pub fn selected_project(&self) -> Option<ProjectId> {
        self.selected_project
    }

    // ----- workspaces -----

    pub fn workspaces(&self) -> &[Workspace] {
        &self.workspaces
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    /// What the window shows: the selected workspace, else the selected project.
    pub fn scope(&self) -> Option<Scope> {
        self.selected_workspace
            .map(Scope::Workspace)
            .or(self.selected_project.map(Scope::Project))
    }

    pub fn selected_workspace(&self) -> Option<WorkspaceId> {
        self.selected_workspace
    }

    pub fn scope_name(&self, scope: Scope) -> Option<String> {
        match scope {
            Scope::Project(id) => self.project(id).map(|p| p.name.clone()),
            Scope::Workspace(id) => self.workspace(id).map(|w| w.name.clone()),
        }
    }

    /// [`AppModel::home_of`] with `selected` for the selected one (a layout being restored).
    pub fn home_among(
        &self,
        project: ProjectId,
        selected: Option<WorkspaceId>,
    ) -> Option<WorkspaceId> {
        home_of(project, &self.workspaces, selected)
    }

    /// The project with several repositories that `project` is part of (see [`home_of`]).
    pub fn home_of(&self, project: ProjectId) -> Option<WorkspaceId> {
        home_of(project, &self.workspaces, self.selected_workspace)
    }

    /// The scope `project` is shown in: the one with several repositories it is part of, else
    /// the project itself.
    pub fn shown_scope(&self, project: ProjectId) -> Scope {
        self.home_of(project)
            .map_or(Scope::Project(project), Scope::Workspace)
    }

    /// What can be selected: every project with several repositories, and every project that
    /// is in none of them.
    pub fn scopes(&self) -> Vec<Scope> {
        let projects: Vec<ProjectId> = self.projects.iter().map(|p| p.id).collect();
        scopes(&self.workspaces, &projects)
    }

    /// Whether several repositories are on screen, so that each has to be named.
    pub fn several(&self, scope: Scope) -> bool {
        self.scope_projects(scope).len() > 1
    }

    /// The projects of a scope, in the workspace's order.
    pub fn scope_projects(&self, scope: Scope) -> Vec<ProjectId> {
        match scope {
            Scope::Project(id) => vec![id],
            Scope::Workspace(id) => self
                .workspace(id)
                .map(|w| w.projects.clone())
                .unwrap_or_default(),
        }
    }

    /// The tasks of the selected project, or of all the workspace's projects; oldest first.
    pub fn visible_tasks(&self) -> Vec<&Task> {
        let projects = self
            .scope()
            .map(|s| self.scope_projects(s))
            .unwrap_or_default();
        let mut v: Vec<&Task> = self
            .tasks
            .values()
            .filter(|t| projects.contains(&t.project_id))
            .collect();
        v.sort_by_key(|t| t.created_at);
        v
    }

    /// The repository's name while several are on screen.
    pub fn repo_name(&self, project: ProjectId) -> Option<String> {
        let selected = self.selected_workspace.and_then(|w| self.workspace(w));
        repo_beside(selected, self.project(project)?)
    }

    /// The repositories of a scope as they are listed: (id, name). The only one of a project
    /// is named after its folder, since the project's name may be another.
    pub fn repositories(&self, scope: Scope) -> Vec<(ProjectId, String)> {
        let ids = self.scope_projects(scope);
        let several = ids.len() > 1;
        ids.into_iter()
            .filter_map(|id| {
                let p = self.project(id)?;
                let name = if several {
                    p.name.clone()
                } else {
                    orch_runtime::folder_name(&p.root)
                };
                Some((id, name))
            })
            .collect()
    }

    /// A task's number as shown: "#12", with several repositories "backend #12".
    pub fn task_label(&self, task: &Task) -> String {
        numbered(task.number, self.repo_name(task.project_id))
    }

    /// The name of a repository's tab: `what`, with several repositories with its name.
    pub fn repo_tab(&self, project: ProjectId, what: &str) -> String {
        match self.repo_name(project) {
            Some(repo) => format!("{what} \u{b7} {repo}"),
            None => what.to_string(),
        }
    }

    /// Create a project with several repositories, or change its name or repositories.
    pub fn save_workspace(&mut self, w: Workspace, cx: &mut Context<Self>) -> Result<WorkspaceId> {
        // A project gained must not bring its own running orchestrator along.
        let scope = Scope::Workspace(w.id);
        if self.orchestrator_alive(scope, cx)
            && let Some(other) = self.running_beside(scope, &w.projects, cx)
        {
            return Err(anyhow!(
                "the orchestrator of {other} is still running; wrap up and quit it before adding \
                 its repository"
            ));
        }
        let joining: Vec<ProjectId> = w
            .projects
            .iter()
            .filter(|p| {
                !self
                    .workspace(w.id)
                    .is_some_and(|old| old.projects.contains(p))
            })
            .copied()
            .collect();
        // One that runs on its own would go on without the user being able to open it.
        self.check_quiet(&joining, cx)?;
        let w = self.rt.save_workspace(w)?;
        let id = w.id;
        self.joined(&joining);
        self.put_workspace(w, cx);
        self.forget_dissolved(cx);
        self.reload_projects(cx);
        Ok(id)
    }

    /// Add repositories to what is shown (a settings page's "Add repository…"). A project
    /// with one repository becomes one with several, which the user notices only by the
    /// repositories added.
    pub fn add_repositories(
        &mut self,
        scope: Scope,
        added: &[ProjectId],
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.check_may_add(scope, added, cx)?;
        match scope {
            Scope::Workspace(id) => {
                let mut w = self
                    .workspace(id)
                    .cloned()
                    .ok_or_else(|| anyhow!("this project was removed from Halyard"))?;
                w.projects.extend_from_slice(added);
                self.save_workspace(w, cx)?;
            }
            Scope::Project(base) => {
                let w = self.rt.grow_project(base, added)?;
                let mut joined = added.to_vec();
                joined.push(base);
                self.joined(&joined);
                self.grown = Some((base, w.id));
                self.put_workspace(w, cx);
                self.forget_dissolved(cx);
                self.reload_projects(cx);
                cx.emit(ModelEvent::SelectionChanged);
            }
        }
        Ok(())
    }

    /// Whether `added` can join what `scope` shows now, as far as running orchestrators go.
    pub fn check_may_add(&self, scope: Scope, added: &[ProjectId], cx: &App) -> Result<()> {
        if self.scope_projects(scope).len() == 1 && self.orchestrator_alive(scope, cx) {
            return Err(anyhow!(
                "the orchestrator of this project is still running, for this one repository; \
                 wrap up and quit it first"
            ));
        }
        self.check_quiet(added, cx)
    }

    /// Refuses while one of `projects` has an orchestrator running of its own.
    pub fn check_quiet(&self, projects: &[ProjectId], cx: &App) -> Result<()> {
        for p in projects {
            let mut own = self.rt.own_scopes(*p);
            own.push((*p).into());
            if own.iter().any(|s| self.orchestrator_alive(*s, cx)) {
                let name = self.scope_name(self.shown_scope(*p)).unwrap_or_default();
                return Err(anyhow!(
                    "the orchestrator of {name} is still running; wrap up and quit it first"
                ));
            }
        }
        Ok(())
    }

    /// Forget the projects that are gone because their only repository joined another.
    fn forget_dissolved(&mut self, cx: &mut Context<Self>) {
        let gone: Vec<WorkspaceId> = self
            .workspaces
            .iter()
            .map(|w| w.id)
            .filter(|w| self.rt.workspace(*w).is_none())
            .collect();
        for id in gone {
            self.forget_workspace(id, cx);
        }
    }

    /// Repositories that joined a project have no orchestrator of their own any more.
    fn joined(&mut self, projects: &[ProjectId]) {
        for p in projects {
            let scope = Scope::Project(*p);
            self.terminals.remove(&scope);
            if let Some(s) = self.orchestrators.remove(&scope) {
                s.server.shutdown();
            }
        }
    }

    /// Projects may have changed their name or orchestrator along with a workspace; the bus
    /// says so too, but only later.
    fn reload_projects(&mut self, cx: &mut Context<Self>) {
        match self.rt.store().list_projects() {
            Ok(projects) => self.projects = projects,
            Err(e) => tracing::warn!("reading the projects failed: {e}"),
        }
        cx.emit(ModelEvent::ProjectsChanged);
        cx.notify();
    }

    /// The repository that just became one of several, if it did; told once.
    pub fn take_grown(&mut self) -> Option<(ProjectId, WorkspaceId)> {
        self.grown.take()
    }

    /// Change a project's name.
    pub fn rename(&mut self, scope: Scope, name: &str, cx: &mut Context<Self>) -> Result<()> {
        match scope {
            Scope::Project(id) => {
                if self.project(id).is_some_and(|p| p.name == name.trim()) {
                    return Ok(());
                }
                let renamed = self.rt.rename_project(id, name)?;
                if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                    *p = renamed;
                }
                cx.emit(ModelEvent::ProjectsChanged);
                cx.notify();
            }
            Scope::Workspace(id) => {
                let Some(w) = self.workspace(id).cloned() else {
                    return Ok(());
                };
                if w.name != name.trim() {
                    let name = name.to_string();
                    self.save_workspace(Workspace { name, ..w }, cx)?;
                }
            }
        }
        Ok(())
    }

    /// Take a repository out of a project with several: it becomes a project of its own.
    pub fn remove_repository(
        &mut self,
        id: WorkspaceId,
        project: ProjectId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut w = self
            .workspace(id)
            .cloned()
            .ok_or_else(|| anyhow!("this project was removed from Halyard"))?;
        w.projects.retain(|p| *p != project);
        self.save_workspace(w, cx)?;
        Ok(())
    }

    /// Split a project with several repositories into one project each; they and their tasks
    /// stay.
    pub fn remove_workspace(&mut self, id: WorkspaceId, cx: &mut Context<Self>) -> Result<()> {
        if self.orchestrator_alive(id.into(), cx) {
            return Err(anyhow!(
                "its orchestrator is still running; quit it in its terminal tab first"
            ));
        }
        self.rt.remove_workspace(id)?;
        self.forget_workspace(id, cx);
        self.reload_projects(cx);
        Ok(())
    }

    fn put_workspace(&mut self, w: Workspace, cx: &mut Context<Self>) {
        match self.workspaces.iter_mut().find(|x| x.id == w.id) {
            Some(x) if *x == w => return,
            Some(x) => *x = w,
            None => self.workspaces.push(w),
        }
        self.keep_selection_home();
        cx.emit(ModelEvent::ProjectsChanged);
        cx.notify();
    }

    fn forget_workspace(&mut self, id: WorkspaceId, cx: &mut Context<Self>) {
        let Some(ix) = self.workspaces.iter().position(|w| w.id == id) else {
            return;
        };
        self.workspaces.remove(ix);
        self.terminals.remove(&id.into());
        if let Some(s) = self.orchestrators.remove(&id.into()) {
            s.server.shutdown();
        }
        if self.selected_workspace == Some(id) {
            self.selected_workspace = None;
            self.keep_selection_home();
            cx.emit(ModelEvent::SelectionChanged);
        }
        cx.emit(ModelEvent::WorkspaceRemoved(id));
        cx.emit(ModelEvent::ProjectsChanged);
        cx.notify();
    }

    /// With a workspace selected, the project in focus is one of its projects.
    fn keep_focus_in_workspace(&mut self) {
        let Some(w) = self.selected_workspace.and_then(|w| self.workspace(w)) else {
            return;
        };
        if !self
            .selected_project
            .is_some_and(|p| w.projects.contains(&p))
        {
            self.selected_project = w.projects.first().copied();
        }
    }

    /// Put `project` in focus, and select the project it belongs to.
    fn focus_project(&mut self, project: ProjectId) {
        self.selected_project = Some(project);
        self.selected_workspace = self.home_of(project);
    }

    /// A repository that is part of a project with several is never selected on its own.
    fn keep_selection_home(&mut self) {
        if self.selected_workspace.is_none() {
            self.selected_workspace = self.selected_project.and_then(|p| self.home_of(p));
        }
        self.keep_focus_in_workspace();
    }

    // ----- running orchestrators -----

    pub fn set_terminal(&mut self, scope: Scope, terminal: &Entity<TerminalPanel>) {
        self.terminals.insert(scope, terminal.downgrade());
        // A new session has not read what the last one did.
        let projects = self.scope_projects(scope);
        let tasks = &self.tasks;
        self.looked.retain(|id| {
            tasks
                .get(id)
                .is_some_and(|t| !projects.contains(&t.project_id))
        });
        // It starts with a list of the open tasks.
        self.settled.retain(|id| {
            tasks
                .get(&id)
                .is_some_and(|t| !projects.contains(&t.project_id))
        });
    }

    /// Whether the scope's orchestrator CLI is still running.
    pub fn orchestrator_alive(&self, scope: Scope, cx: &App) -> bool {
        self.terminals
            .get(&scope)
            .and_then(|t| t.upgrade())
            .and_then(|t| t.read(cx).session().cloned())
            .is_some_and(|s| s.exit_status().is_none())
    }

    /// How long the scope's orchestrator has printed nothing and been in no tool call; `None`
    /// if none runs.
    fn orchestrator_quiet(&self, scope: Scope, cx: &App) -> Option<Duration> {
        let terminal = self.terminals.get(&scope)?.upgrade()?;
        let session = terminal.read(cx).session()?;
        if session.exit_status().is_some() {
            return None;
        }
        let silent = session.idle_for();
        let server = self.orchestrators.get(&scope).map(|o| &o.server);
        let calls = server.and_then(|s| s.idle_for());
        Some(calls.map_or(silent, |c| c.min(silent)))
    }

    /// What the scope's orchestrator CLI reports about its prompt, and Halyard sees typed.
    pub fn orchestrator_prompt(&self, scope: Scope) -> Option<Arc<Prompt>> {
        let session = self.orchestrators.get(&scope)?;
        Some(session.server.prompt().clone())
    }

    /// How the scope's orchestrator stands for a message about settled tasks; `None` if none
    /// runs.
    fn orchestrator(&self, scope: Scope, cx: &App) -> Option<Orchestrator> {
        let terminal = self.terminals.get(&scope)?.upgrade()?;
        let terminal = terminal.read(cx);
        let session = terminal.session()?;
        if session.exit_status().is_some() {
            return None;
        }
        let server = &self.orchestrators.get(&scope)?.server;
        let at_prompt = server.prompt().ready();
        Some(Orchestrator {
            wanted: self.rt.tell_orchestrator(scope),
            at_prompt,
            may_go_on: server.prompt().may_go_on(),
            // Only looked at if it matters.
            on_screen: at_prompt.is_some() && terminal.prompt_box().is_some_and(|p| p.is_empty()),
            in_tool_call: server.idle_for() == Some(Duration::ZERO),
            silent: session.idle_for(),
        })
    }

    /// Tell the orchestrators that stand idle at their prompt of the tasks that settled and
    /// that they have not heard of. This neither starts one nor shows its tab.
    fn tell_orchestrators(&mut self, cx: &mut Context<Self>) {
        let mut due: HashMap<Scope, Vec<(&Task, Duration)>> = HashMap::new();
        for task in self.tasks.values() {
            if let Some(settled_for) = self.settled.due(task.id) {
                let tasks = due.entry(self.task_scope(task)).or_default();
                tasks.push((task, settled_for));
            }
        }
        let mut messages = Vec::new();
        for (scope, mut tasks) in due {
            tasks.sort_by_key(|(t, _)| t.created_at);
            let named: Vec<Due> = tasks
                .iter()
                .map(|(t, settled_for)| Due {
                    label: self.label_in(t, scope),
                    failed: t.state == TaskState::Failed,
                    settled_for: *settled_for,
                })
                .collect();
            let orchestrator = self.orchestrator(scope, cx);
            if let Some(text) = orchestrator.and_then(|o| nudge::message(&named, &o)) {
                let ids: Vec<TaskId> = tasks.iter().map(|(t, _)| t.id).collect();
                messages.push((scope, text, ids));
            }
        }
        for (scope, text, ids) in messages {
            if let Ok(sending) = self.type_message(scope, text, false, cx) {
                sending.detach();
                // Also if it is not sent in the end: it is not said twice.
                ids.into_iter().for_each(|id| self.settled.told(id));
                cx.emit(ModelEvent::ReviewChanged);
                cx.notify();
            }
        }
    }

    /// Type a line that the user asked for with a button into the scope's running orchestrator
    /// and send it. Refused at once if it must not be typed now; the job ends with whether it
    /// was sent. A CLI that reports nothing about its prompt gets it in any case.
    pub fn send_line(
        &self,
        scope: Scope,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<Job<Result<(), Blocked>>, Blocked> {
        // A TUI would send at the first line break.
        let line = nudge::one_line(text);
        if self.orchestrators.get(&scope).is_some_and(|o| o.signals) {
            return self.type_message(scope, line, true, cx);
        }
        let terminal = self.terminals.get(&scope).and_then(WeakEntity::upgrade);
        let terminal = terminal.ok_or(Blocked::NoPrompt)?;
        terminal.read(cx).type_bytes(line.as_bytes());
        Ok(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(BEFORE_RETURN).await;
            terminal.update(cx, |terminal, _| terminal.type_bytes(b"\r"));
            Ok(())
        }))
    }

    /// Type `text` into the scope's orchestrator and, if nothing came between and it stands
    /// there alone, press Return. `asked`: the user wants it now, also during a turn; else it
    /// is a message of Halyard's own, which needs an idle orchestrator. Refused if it must not
    /// be typed now; the job ends with whether it was sent.
    fn type_message(
        &self,
        scope: Scope,
        text: String,
        asked: bool,
        cx: &mut Context<Self>,
    ) -> Result<Job<Result<(), Blocked>>, Blocked> {
        let terminal = self.terminals.get(&scope).and_then(WeakEntity::upgrade);
        let session = terminal
            .as_ref()
            .and_then(|t| t.read(cx).session().cloned());
        let prompt = self.orchestrator_prompt(scope);
        let (Some(terminal), Some(session), Some(prompt)) = (terminal, session, prompt) else {
            return Err(Blocked::NoPrompt);
        };
        if asked {
            // As a key does: what is looked at is the end.
            session.scroll(ScrollTo::Bottom);
            prompt.begin_asked(nudge::shown(terminal.read(cx).prompt_box().as_ref()))?;
        } else if !prompt.begin() {
            return Err(Blocked::Busy);
        }
        // Not through the panel, which would take it for the user's.
        session.write(text.as_bytes().to_vec());
        Ok(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(BEFORE_RETURN).await;
            let mut before = None;
            for _ in 0..RETURN_LOOKS {
                // One step on this thread, where the user's keys arrive, too.
                let over = terminal.update(cx, |terminal, _| {
                    if session.exit_status().is_some() {
                        return Some(Err(Blocked::NoPrompt));
                    }
                    if let Err(blocked) = prompt.may_send() {
                        return Some(Err(blocked));
                    }
                    let shown = terminal.prompt_box();
                    let stands = shown.as_ref().is_some_and(|p| match asked {
                        false => p.holds(&text),
                        // It may show in part only: all of it has arrived when it stays so.
                        true => p.shows(&text) && before == shown,
                    });
                    before = shown;
                    stands.then(|| {
                        prompt.end(true);
                        session.write(b"\r".to_vec());
                        Ok(())
                    })
                });
                if let Some(over) = over {
                    // Does nothing if it was sent.
                    prompt.end(false);
                    return over;
                }
                cx.background_executor().timer(RETURN_LOOK).await;
            }
            prompt.end(false);
            Err(Blocked::NoPrompt)
        }))
    }

    /// The name of another scope whose running orchestrator works on one of `projects`. Two
    /// of them would plan conflicting work in the same repository.
    pub fn running_beside(&self, scope: Scope, projects: &[ProjectId], cx: &App) -> Option<String> {
        self.terminals
            .keys()
            .filter(|s| **s != scope && self.orchestrator_alive(**s, cx))
            .find(|s| {
                self.scope_projects(**s)
                    .iter()
                    .any(|p| projects.contains(p))
            })
            .and_then(|s| self.scope_name(*s))
    }

    pub fn selected_task(&self) -> Option<TaskId> {
        self.selected_task
    }

    /// The credential set the task asked for and that is not entered yet, and where it belongs.
    pub fn credential_request(&self, task: TaskId) -> Option<(Scope, String)> {
        self.rt.credential_request(task)
    }

    pub fn merge_pending(&self, task: TaskId) -> bool {
        self.pending_merges.contains_key(&task)
    }

    pub fn has_orchestrator(&self, scope: Scope) -> bool {
        self.orchestrators.contains_key(&scope)
    }

    // ----- Graph columns -----

    /// Whether files and diffs wrap long lines (see `wrap.rs`).
    pub fn wrap_lines(&self) -> bool {
        self.wrap_lines
    }

    pub fn set_wrap_lines(&mut self, on: bool) -> Result<()> {
        self.wrap_lines = on;
        self.set_setting(crate::wrap::KEY, (!on).then_some("false"))
    }

    pub fn projects_view_open(&self) -> bool {
        self.projects_view_open
    }

    /// Open or close the Projects view; kept across restarts.
    pub fn toggle_projects_view(&mut self, cx: &mut Context<Self>) {
        self.projects_view_open = !self.projects_view_open;
        let value = (!self.projects_view_open).then_some("false");
        if let Err(e) = self.set_setting(PROJECTS_VIEW_KEY, value) {
            tracing::warn!("whether the Projects view is open was not saved: {e:#}");
        }
        cx.emit(ModelEvent::ProjectsViewToggled);
        cx.notify();
    }

    pub fn graph_columns(&self) -> &GraphColumns {
        &self.graph_columns
    }

    /// A value from the settings table.
    pub fn setting(&self, key: &str) -> Option<String> {
        self.rt.setting(key)
    }

    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        self.rt.set_setting(key, value)
    }

    /// Change the Graph columns; saved shortly after (a drag saves once at its end).
    pub fn set_graph_columns(&mut self, cols: GraphColumns, cx: &mut Context<Self>) {
        if cols == self.graph_columns {
            return;
        }
        self.graph_columns = cols;
        cx.emit(ModelEvent::GraphColumnsChanged);
        self._save_columns = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |m, _| {
                let json = m.graph_columns.to_json();
                if let Err(e) = m.rt.set_setting(crate::graph_columns::KEY, Some(&json)) {
                    eprintln!("halyard: saving the Graph columns failed: {e:#}");
                }
            });
        }));
    }

    // ----- removing a project -----

    /// The project's task branches that still exist and were never merged (title, branch).
    pub fn unmerged_branches(&self, project: ProjectId) -> Vec<(String, String)> {
        self.rt.unmerged_branches(project).unwrap_or_default()
    }

    /// The repositories removing the project with several would delete, and those that stay
    /// (see `Runtime::removal_of`).
    pub fn removal_of(&self, id: WorkspaceId) -> (Vec<ProjectId>, Vec<ProjectId>) {
        self.workspace(id)
            .map(|w| self.rt.removal_of(w))
            .unwrap_or_default()
    }

    /// Remove a project from Halyard (see `Runtime::remove_project`). The caller makes
    /// sure its orchestrator is not running. Returns what git cleanup could not do.
    pub fn remove_project(
        &mut self,
        project: ProjectId,
        clean_git: bool,
        cx: &mut Context<Self>,
    ) -> Result<Vec<String>> {
        self.check_no_merge_waits(&[project])?;
        let problems = self.enter(|| self.rt.remove_project(project, clean_git))?;
        self.forget_projects(&[project], cx);
        Ok(problems)
    }

    /// [`AppModel::remove_project`] for a project with several repositories, with all of
    /// them (see `Runtime::remove_with_repositories`).
    pub fn remove_with_repositories(
        &mut self,
        id: WorkspaceId,
        clean_git: bool,
        cx: &mut Context<Self>,
    ) -> Result<Vec<String>> {
        let (gone, _) = self.removal_of(id);
        self.check_no_merge_waits(&self.scope_projects(id.into()))?;
        let problems = self.enter(|| self.rt.remove_with_repositories(id, clean_git))?;
        // The repositories first, so that none of them is selected once the project is gone.
        self.forget_projects(&gone, cx);
        self.forget_workspace(id, cx);
        Ok(problems)
    }

    fn check_no_merge_waits(&self, projects: &[ProjectId]) -> Result<()> {
        let waiting: Vec<String> = self
            .pending_merges
            .keys()
            .filter_map(|t| self.tasks.get(t))
            .filter(|t| projects.contains(&t.project_id))
            .map(|t| t.title.clone())
            .collect();
        if !waiting.is_empty() {
            return Err(anyhow!(
                "a merge waits for your approval; approve or decline it first: {}",
                waiting.join(", ")
            ));
        }
        Ok(())
    }

    /// Drop removed projects and everything of them the model holds. All at once, so that
    /// none of them is selected in place of another.
    fn forget_projects(&mut self, projects: &[ProjectId], cx: &mut Context<Self>) {
        let projects: Vec<ProjectId> = projects
            .iter()
            .copied()
            .filter(|p| self.project(*p).is_some())
            .collect();
        if projects.is_empty() {
            return;
        }
        self.projects.retain(|p| !projects.contains(&p.id));
        let gone: Vec<TaskId> = self
            .tasks
            .values()
            .filter(|t| projects.contains(&t.project_id))
            .map(|t| t.id)
            .collect();
        for t in &gone {
            self.tasks.remove(t);
            self.looked.remove(t);
            self.settled.retain(|id| id != *t);
            self.clocks.remove(t);
            self.steps.remove(t);
            self.subagents.remove(t);
        }
        for p in &projects {
            let scope = Scope::Project(*p);
            self.terminals.remove(&scope);
            if let Some(s) = self.orchestrators.remove(&scope) {
                s.server.shutdown();
            }
        }
        for w in &mut self.workspaces {
            w.projects.retain(|p| !projects.contains(p));
        }
        let empty: Vec<WorkspaceId> = self
            .workspaces
            .iter()
            .filter(|w| w.projects.is_empty())
            .map(|w| w.id)
            .collect();
        for id in empty {
            self.forget_workspace(id, cx);
        }
        if self.selected_task.is_some_and(|t| gone.contains(&t)) {
            self.selected_task = None;
        }
        if self.selected_project.is_some_and(|p| projects.contains(&p)) {
            self.selected_project = self.projects.first().map(|p| p.id);
            self.keep_selection_home();
            self.selected_commit = None;
            cx.emit(ModelEvent::SelectionChanged);
        }
        for project in projects {
            cx.emit(ModelEvent::ProjectRemoved(project));
        }
        cx.emit(ModelEvent::ProjectsChanged);
        cx.notify();
    }

    // ----- selection -----

    /// Show a project in the window (a card in the Projects view). A repository that is part
    /// of a project with several selects that one.
    pub fn select_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let scope = match scope {
            Scope::Project(p) => self.shown_scope(p),
            w => w,
        };
        if self.scope() == Some(scope) {
            return;
        }
        match scope {
            Scope::Project(id) => {
                self.selected_workspace = None;
                self.selected_project = Some(id);
            }
            Scope::Workspace(id) => {
                self.selected_workspace = Some(id);
                self.keep_focus_in_workspace();
            }
        }
        self.selected_task = None;
        self.selected_commit = None;
        cx.emit(ModelEvent::SelectionChanged);
        cx.notify();
    }

    /// The workspace's Graph switches to `project`: it becomes the selected project, and no
    /// commit or comparison of another repository stays selected.
    pub fn show_repository(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if self
            .selected_commit
            .as_ref()
            .is_some_and(|s| s.project != project)
        {
            self.select_commit(None, cx);
        }
        self.select_project(project, cx);
    }

    /// Put a project in focus; a workspace that holds it stays selected.
    pub fn select_project(&mut self, id: ProjectId, cx: &mut Context<Self>) {
        if self.selected_project != Some(id) {
            self.focus_project(id);
            self.selected_task = None;
            self.selected_commit = None;
            cx.emit(ModelEvent::SelectionChanged);
            cx.notify();
        }
    }

    /// Select a task and show its thread in the center (or select none). Selecting the
    /// selected task again still opens it, so a closed thread tab comes back.
    pub fn select_task(&mut self, id: Option<TaskId>, cx: &mut Context<Self>) {
        self.focus_task(id, cx);
        if let Some(task) = id {
            let beside = false;
            cx.emit(ModelEvent::OpenThread { task, beside });
        }
    }

    /// Select a task and show its thread next to the Inspector; the center stays as it is.
    pub fn open_beside(&mut self, task: TaskId, cx: &mut Context<Self>) {
        self.focus_task(Some(task), cx);
        let beside = true;
        cx.emit(ModelEvent::OpenThread { task, beside });
    }

    fn focus_task(&mut self, id: Option<TaskId>, cx: &mut Context<Self>) {
        if self.selected_task != id || id.is_some() {
            if let Some(p) = id.and_then(|id| self.tasks.get(&id)).map(|t| t.project_id) {
                self.focus_project(p);
            }
            self.selected_task = id;
            if id.is_some() {
                self.selected_commit = None;
            }
            cx.emit(ModelEvent::SelectionChanged);
            cx.notify();
        }
    }

    pub fn center_view(&self) -> Option<&CenterView> {
        self.center_view.as_ref()
    }

    /// Whether the displayed center tab shows `target`.
    pub fn shows(&self, target: &OpenTarget) -> bool {
        matches!(&self.center_view, Some(CenterView::Target(t)) if t == target)
    }

    /// A center tab reports that it is (`shown`) or stopped being the displayed tab.
    /// Stopping clears only that view, so the order of the two reports does not matter.
    /// A tab of a task that becomes the displayed one selects that task (see
    /// [`task_to_select`]); no tab is opened or moved.
    pub fn set_center_view(&mut self, view: CenterView, shown: bool, cx: &mut Context<Self>) {
        let next = if shown {
            Some(view)
        } else if self.center_view.as_ref() == Some(&view) {
            None
        } else {
            return;
        };
        if next != self.center_view {
            self.center_view = next;
            cx.emit(ModelEvent::CenterViewChanged);
            cx.notify();
            self.follow_center_view(cx);
        }
    }

    /// Select the task of the displayed tab, so the Inspector acts on what is on screen.
    fn follow_center_view(&mut self, cx: &mut Context<Self>) {
        let Some(view) = &self.center_view else {
            return;
        };
        let shown = self
            .scope()
            .map(|s| self.scope_projects(s))
            .unwrap_or_default();
        let found = task_to_select(
            view,
            |id| self.tasks.get(&id).map(|t| t.project_id),
            &shown,
            self.selected_task,
            self.selected_commit.is_some(),
        );
        if let Some((task, project)) = found {
            // Within what is selected: the project in the window stays.
            self.selected_project = Some(project);
            self.selected_task = Some(task);
            self.selected_commit = None;
            cx.emit(ModelEvent::SelectionChanged);
        }
    }

    pub fn selected_commit(&self) -> Option<&CommitSelection> {
        self.selected_commit.as_ref()
    }

    /// Announce that `project`'s working tree, index or commits changed.
    pub fn repo_changed(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        cx.emit(ModelEvent::RepoChanged(project));
    }

    /// Select a History row (or none). Selecting a commit deselects the task, so the
    /// inspector shows the commit.
    pub fn select_commit(&mut self, sel: Option<CommitSelection>, cx: &mut Context<Self>) {
        if self.selected_commit != sel {
            if let Some(sel) = &sel {
                self.focus_project(sel.project);
                self.selected_task = None;
            }
            self.selected_commit = sel;
            cx.emit(ModelEvent::SelectionChanged);
            cx.notify();
        }
    }

    /// The user picked a Graph row: select it and show it in the Inspector, also when the
    /// row was selected already.
    pub fn show_commit(&mut self, sel: CommitSelection, cx: &mut Context<Self>) {
        self.select_commit(Some(sel), cx);
        cx.emit(ModelEvent::ShowInspector);
    }

    /// Show `target` in the preview tab (see [`ModelEvent::Preview`]).
    pub fn preview(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        cx.emit(ModelEvent::Preview(target));
    }

    /// Ask the workspace to close the tab with `target`.
    pub fn close_target(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        cx.emit(ModelEvent::CloseTarget(target));
    }

    /// Ask the workspace to close tabs around `panel` (from a tab's right-click menu).
    pub fn close_tabs(&mut self, panel: PanelId, which: CloseTabs, cx: &mut Context<Self>) {
        cx.emit(ModelEvent::CloseTabs(panel, which));
    }

    /// A tab's title was clicked.
    pub fn click_tab(&mut self, panel: PanelId, cx: &mut Context<Self>) {
        cx.emit(ModelEvent::TabClicked(panel));
    }

    /// Ask the workspace to show `target` in a center tab.
    pub fn open(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        cx.emit(ModelEvent::Open(target));
    }

    /// Show a file to be read, also when its tab is open and shows the source.
    pub fn open_rendered(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        cx.emit(ModelEvent::Open(target.clone()));
        cx.emit(ModelEvent::ShowRendered(target));
    }

    /// Where the pictures kept of a task are.
    pub fn kept_dir(&self, task: TaskId) -> Option<PathBuf> {
        self.rt.kept_dir(task)
    }

    /// The root directory of a project.
    pub fn project_root(&self, id: ProjectId) -> Option<PathBuf> {
        self.project(id).map(|p| p.root.clone())
    }

    // ----- actions (errors are returned for the caller to show) -----

    /// Register a git repository as a project and select it.
    pub fn add_project(&mut self, root: &Path, cx: &mut Context<Self>) -> Result<ProjectId> {
        let known = self.projects.len();
        let id = self.register_project(root, cx)?;
        if self.projects.len() == known {
            self.select_scope(id.into(), cx);
        } else {
            self.select_project(id, cx);
        }
        Ok(id)
    }

    /// Add `root` as a project without showing it; the existing one if Halyard knows the folder.
    pub fn register_project(&mut self, root: &Path, cx: &mut Context<Self>) -> Result<ProjectId> {
        let root = root
            .canonicalize()
            .with_context(|| format!("{}", root.display()))?;
        if let Some(p) = self.projects.iter().find(|p| p.root == root) {
            return Ok(p.id);
        }
        let name = orch_runtime::folder_name(&root);
        let project = self.rt.add_project(Project {
            id: ProjectId::new(),
            name,
            root,
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        })?;
        let id = project.id;
        if !self.projects.iter().any(|p| p.id == id) {
            self.projects.push(project);
        }
        cx.emit(ModelEvent::ProjectsChanged);
        cx.notify();
        Ok(id)
    }

    /// Make `root` a git repository (first commit of its files), then add it as a project.
    pub fn init_repo_and_add(&mut self, root: &Path, cx: &mut Context<Self>) -> Result<ProjectId> {
        orch_git::Repo::init(root)?;
        self.add_project(root, cx)
    }

    /// Add `root` as a project; when it is not a git repository, ask the user (through the
    /// workspace) whether to initialize one instead of failing.
    pub fn add_project_or_ask(&mut self, root: &Path, cx: &mut Context<Self>) -> Result<()> {
        match self.add_project(root, cx) {
            Err(e) if is_not_a_repo(&e) => {
                cx.emit(ModelEvent::AskInitRepo(root.to_path_buf()));
                Ok(())
            }
            res => res.map(|_| ()),
        }
    }

    /// The command for a new orchestrator session of the project or workspace, run
    /// interactively in a terminal panel; starts its MCP server the first time. `goal` is sent with
    /// the instructions and the last session's handoff (empty: none).
    pub fn orchestrator_spawn(&mut self, scope: Scope, goal: String) -> Result<SpawnOptions> {
        let name = self
            .scope_agent(scope)
            .ok_or_else(|| anyhow!("unknown project"))?;
        let repos: Vec<Project> = self
            .scope_projects(scope)
            .into_iter()
            .filter_map(|p| self.project(p).cloned())
            .collect();
        let subject = subject(self.scope_name(scope).unwrap_or_default(), repos)
            .ok_or_else(|| anyhow!("unknown project"))?;
        let agents = self.rt.agents();
        let agent = agents
            .iter()
            .find(|a| a.name == name)
            .cloned()
            .ok_or_else(|| anyhow!("no agent named '{name}'"))?;
        // grok and agy reach our server through the registered stdio bridge.
        let bridged = !mcp_link::loads_per_session(agent.kind);
        if bridged {
            let exe = mcp_link::current_exe()?;
            let link = mcp_link::status(&agent, &exe);
            if !link.is_ready() {
                return Err(anyhow!(
                    "{} is not connected to Halyard yet: connect it in Settings → AIs",
                    agent.name
                ));
            }
        }
        if !self.orchestrators.contains_key(&scope) {
            let approver: Arc<dyn MergeApprover> = Arc::new(UiApprover {
                tx: self.approvals.clone(),
                rt: self.rt.clone(),
            });
            let rt = self.rt.clone();
            let server = self.tokio.block_on(orch_mcp::serve(rt, scope, approver))?;
            self.orchestrators.insert(
                scope,
                OrchestratorSession {
                    server,
                    started: chrono::Utc::now(),
                    signals: false,
                },
            );
        }
        let server = &self.orchestrators[&scope].server;
        let run_dir = default_db_path()
            .parent()
            .map(|d| d.join("run"))
            .unwrap_or_else(|| "run".into());
        let cfg = write_claude_mcp_config(server, &run_dir)?;
        // The orchestrator runs on its AI's default model from Settings, if one is set.
        let model = self.rt.default_model(&agent.name);
        let context = self.rt.session_context(scope);
        let session = server.prompt().new_session();
        let signal = signal_setup(server, &agent, session, &run_dir)?;
        let signals = signal.is_some();
        let messages = signals && self.rt.tell_orchestrator(scope);
        let mut spec = orchestrator_spec(&agent);
        let mut signal_env = Vec::new();
        if let Some(signal) = signal {
            spec.extra_args.extend(signal.args);
            signal_env = signal.env;
        }
        let req =
            orchestrator_request(&subject, &agents, cfg, goal, None, model, context, messages);
        let cmd = adapter_for(spec).interactive_command(&req);
        let mut env = cmd.env;
        env.extend(signal_env);
        if bridged {
            // Only this process (and what it starts) can reach the server through the bridge.
            env.push((orch_mcp::bridge::URL_ENV.into(), server.url()));
            env.push((orch_mcp::bridge::TOKEN_ENV.into(), server.token.clone()));
        }
        if let Some(session) = self.orchestrators.get_mut(&scope) {
            session.signals = signals;
        }
        Ok(SpawnOptions {
            program: cmd.program,
            args: cmd.args,
            cwd: Some(cmd.cwd),
            env,
        })
    }

    // ----- Wrap-up -----

    /// The handoff note the scope's last orchestrator session saved.
    pub fn handoff(&self, scope: Scope) -> Option<orch_runtime::Handoff> {
        self.rt.handoff(scope)
    }

    /// What "Wrap up" asks the scope's orchestrator.
    pub fn wrap_up_prompt(&self, scope: Scope) -> String {
        self.rt.wrap_up_prompt(scope)
    }

    pub fn set_wrap_up_prompt(
        &mut self,
        scope: Scope,
        text: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.rt.set_wrap_up_prompt(scope, text)?;
        cx.notify();
        Ok(())
    }

    /// The scopes quitting should offer a wrap-up for: their orchestrator ran in this run of
    /// Halyard, and a task changed since then and since the last handoff. No two of them
    /// share a project, since their orchestrators could not run side by side: a running one
    /// goes first, then a workspace before its projects.
    pub fn wrap_ups_due(&self, cx: &App) -> Vec<Scope> {
        let mut due: Vec<Scope> = self
            .orchestrators
            .iter()
            .filter(|(scope, session)| {
                let projects = self.scope_projects(**scope);
                let grouped = matches!(scope, Scope::Project(p) if self.home_of(*p).is_some());
                let since = self
                    .rt
                    .handoff(**scope)
                    .map_or(session.started, |h| h.saved_at.max(session.started));
                !grouped
                    && self.running_beside(**scope, &projects, cx).is_none()
                    && self
                        .tasks
                        .values()
                        // Notes are the user's: the orchestrator has nothing to wrap up.
                        .filter(|t| t.state != TaskState::Note)
                        .any(|t| projects.contains(&t.project_id) && t.updated_at > since)
            })
            .map(|(scope, _)| *scope)
            .collect();
        due.sort_by_key(|s| {
            (
                !self.orchestrator_alive(*s, cx),
                matches!(s, Scope::Project(_)),
                *s,
            )
        });
        let mut taken: Vec<ProjectId> = Vec::new();
        due.retain(|s| {
            let projects = self.scope_projects(*s);
            let free = !projects.iter().any(|p| taken.contains(p));
            if free {
                taken.extend(projects);
            }
            free
        });
        due
    }

    /// Whether the note was handed to the orchestrator (which may take a while to plan it).
    pub fn handed_over(&self, note: TaskId) -> bool {
        self.handed.contains(&note)
    }

    pub fn set_handed_over(&mut self, note: TaskId, cx: &mut Context<Self>) {
        self.handed.insert(note);
        cx.notify();
    }

    pub fn cancel_task(&mut self, id: TaskId) -> Result<()> {
        self.enter(|| self.rt.cancel_task(id)).map(|_| ())
    }

    /// Start a held task, see `Runtime::release_task`.
    pub fn release_task(&mut self, id: TaskId) -> Result<Task> {
        let rt = self.rt.clone();
        self.enter(|| rt.release_task(id))
    }

    pub fn retry_task(&mut self, id: TaskId) -> Result<()> {
        let rt = self.rt.clone();
        self.enter(|| rt.retry_task(id)).map(|_| ())
    }

    pub fn send_message(&mut self, id: TaskId, text: String) -> Result<()> {
        let rt = self.rt.clone();
        self.enter(|| rt.send_message(id, text)).map(|_| ())
    }

    /// Merge a task from the UI (user-initiated, so no approval round-trip).
    pub fn merge_task(&mut self, id: TaskId) -> Result<orch_git::MergeOutcome> {
        self.enter(|| self.rt.merge_task(id))
    }

    pub fn diff(&self, id: TaskId) -> Result<String> {
        self.rt.diff(id)
    }

    /// The agent that runs as the scope's orchestrator.
    pub fn scope_agent(&self, scope: Scope) -> Option<String> {
        match scope {
            Scope::Project(id) => self.project(id).map(|p| p.orchestrator_agent.clone()),
            Scope::Workspace(id) => self.workspace(id).map(|w| w.orchestrator_agent.clone()),
        }
    }

    /// The AI for questions about `project`: the one chosen as orchestrator.
    pub fn asked_agent(&self, project: ProjectId) -> Option<String> {
        self.scope_agent(self.shown_scope(project))
    }

    /// Run `job` on the worker threads. Dropping the future stops it.
    fn stoppable<T, F>(&self, job: F) -> impl Future<Output = Result<T>> + use<T, F>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let mut set = tokio::task::JoinSet::new();
        set.spawn_on(job, self.tokio.handle());
        async move {
            match set.join_next().await {
                Some(Ok(res)) => res,
                Some(Err(e)) => Err(anyhow!("{e}")),
                None => Err(anyhow!("it was stopped")),
            }
        }
    }

    /// Let that AI write the message for what is staged: summary and description.
    /// Dropping the future stops the AI.
    pub fn write_commit_message(
        &self,
        project: ProjectId,
        amend: bool,
        draft: String,
    ) -> impl Future<Output = Result<(String, String)>> + use<> {
        let agent = self.asked_agent(project).unwrap_or_default();
        let rt = self.rt.clone();
        self.stoppable(rt.write_commit_message(project, agent, amend, draft))
    }

    /// Start an explanation of a commit by the AI chosen as orchestrator, in a run of its own.
    /// Gives the AI's name, the answer so far whenever it grows, and the whole answer.
    /// Dropping the last stops the AI.
    #[allow(clippy::type_complexity)]
    pub fn explain_commit(
        &self,
        project: ProjectId,
        rev: String,
    ) -> Result<(
        String,
        mpsc::UnboundedReceiver<String>,
        impl Future<Output = Result<orch_runtime::Explanation>> + use<>,
    )> {
        let agent = self
            .asked_agent(project)
            .ok_or_else(|| anyhow!("unknown project"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        let run = self
            .rt
            .clone()
            .explain_commit(project, agent.clone(), rev, move |text| {
                let _ = tx.send(text);
            });
        let answer = self.stoppable(run);
        Ok((agent, rx, answer))
    }

    /// Choose which agent runs as the scope's orchestrator (takes effect on the next start).
    pub fn set_orchestrator_agent(
        &mut self,
        scope: Scope,
        agent: &str,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.rt.agents().iter().any(|a| a.name == agent) {
            return Err(anyhow!("no agent named '{agent}'"));
        }
        let project = match scope {
            Scope::Project(id) => id,
            Scope::Workspace(id) => {
                let w = Workspace {
                    orchestrator_agent: agent.to_string(),
                    ..self
                        .workspace(id)
                        .cloned()
                        .ok_or_else(|| anyhow!("unknown project"))?
                };
                let w = self.rt.save_workspace(w)?;
                self.put_workspace(w, cx);
                return Ok(());
            }
        };
        let p = self
            .projects
            .iter_mut()
            .find(|p| p.id == project)
            .ok_or_else(|| anyhow!("unknown project"))?;
        p.orchestrator_agent = agent.to_string();
        self.rt.store().upsert_project(p)?;
        cx.emit(ModelEvent::ProjectsChanged);
        cx.notify();
        Ok(())
    }

    /// Whether `agent` can be the orchestrator (see [`mcp_link`]); runs the agent's CLI.
    /// The models an AI's CLI accepts (the first call may run its list command).
    pub fn models_async(
        &self,
        agent: String,
    ) -> impl std::future::Future<Output = Result<orch_agents::models::Models, String>> + 'static
    {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.models(&agent).map_err(|e| e.to_string()));
        async move { job.await.map_err(|e| e.to_string()).and_then(|r| r) }
    }

    /// The model an AI runs on when a task names none; `None`: the CLI's default.
    pub fn default_model(&self, agent: &str) -> Option<String> {
        self.rt.default_model(agent)
    }

    pub fn set_default_model(&mut self, agent: &str, model: Option<&str>) -> Result<()> {
        self.rt.set_default_model(agent, model)
    }

    /// The model an AI runs tasks of a difficulty on; `None`: its default model.
    pub fn difficulty_model(&self, agent: &str, d: Difficulty) -> Option<String> {
        self.rt.difficulty_model(agent, d)
    }

    pub fn set_difficulty_model(
        &mut self,
        agent: &str,
        d: Difficulty,
        model: Option<&str>,
    ) -> Result<()> {
        self.rt.set_difficulty_model(agent, d, model)
    }

    /// The AIs that may take the scope's tasks (all unless the user narrowed it).
    pub fn workers(&self, scope: impl Into<Scope>) -> Vec<String> {
        self.rt.workers(scope)
    }

    pub fn set_worker(
        &mut self,
        scope: Scope,
        agent: &str,
        allowed: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.rt.set_worker(scope, agent, allowed)?;
        cx.notify();
        Ok(())
    }

    /// The AI the scope's tasks go to unless the user names another.
    pub fn preferred_worker(&self, scope: impl Into<Scope>) -> Option<String> {
        self.rt.preferred_worker(scope)
    }

    pub fn set_preferred_worker(
        &mut self,
        scope: Scope,
        agent: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.rt.set_preferred_worker(scope, agent)?;
        cx.notify();
        Ok(())
    }

    pub fn agent_link_async(
        &self,
        agent: AgentSpec,
    ) -> impl std::future::Future<Output = McpLink> + 'static {
        let job = self
            .tokio
            .spawn_blocking(move || match mcp_link::current_exe() {
                Ok(exe) => mcp_link::status(&agent, &exe),
                Err(e) => McpLink::Unknown(format!("cannot locate the Halyard binary: {e}")),
            });
        async move {
            job.await
                .unwrap_or_else(|e| McpLink::Unknown(e.to_string()))
        }
    }

    /// The command that would connect `agent` (shown to the user before running it).
    pub fn connect_command(agent: &AgentSpec) -> Option<Vec<String>> {
        let exe = mcp_link::current_exe().ok()?;
        mcp_link::connect_command(agent, &exe)
    }

    /// The command that would disconnect `agent`.
    pub fn disconnect_command(agent: &AgentSpec) -> Option<Vec<String>> {
        mcp_link::disconnect_command(agent)
    }

    /// Run a connect/disconnect command (from [`Self::connect_command`] or
    /// [`Self::disconnect_command`]) on a worker thread; Ok(output) or Err(message).
    pub fn run_link_command_async(
        &self,
        cmd: Vec<String>,
    ) -> impl std::future::Future<Output = Result<String, String>> + 'static {
        let job = self.tokio.spawn_blocking(move || mcp_link::run(&cmd));
        async move { job.await.map_err(|e| e.to_string())? }
    }

    /// [`Self::merge_task`] on a worker thread, so git does not block the UI.
    pub fn merge_task_async(
        &self,
        id: TaskId,
    ) -> impl std::future::Future<Output = Result<orch_git::MergeOutcome>> + 'static {
        let rt = self.rt.clone();
        let job = self.tokio.spawn_blocking(move || rt.merge_task(id));
        async move { job.await.map_err(|e| anyhow!("merge failed: {e}"))? }
    }

    /// Check out another branch in the project folder, on a worker thread. One at a time.
    pub fn switch_branch(
        &mut self,
        project: ProjectId,
        to: orch_git::SwitchTo,
        cx: &mut Context<Self>,
    ) {
        let failed = match to {
            orch_git::SwitchTo::New(_) | orch_git::SwitchTo::NewAt { .. } => "Branch not created.",
            _ => "Not switched.",
        };
        let run = move |rt: &Runtime| rt.switch_branch(project, &to);
        self.move_head(project, failed, cx, run, |_, _| {});
    }

    /// Move the branch checked out in the project folder to a commit, on a worker thread.
    pub fn reset_branch(
        &mut self,
        project: ProjectId,
        branch: String,
        commit: String,
        mode: orch_git::ResetMode,
        cx: &mut Context<Self>,
    ) {
        let run = move |rt: &Runtime| rt.reset_branch(project, &branch, &commit, mode);
        self.move_head(project, "Not reset.", cx, run, move |this, undo| {
            this.resets.entry(project).or_default().extend(undo);
        });
    }

    /// Rebase the branch checked out in the project folder, on a worker thread. Undone like a reset.
    pub fn rebase_branch(
        &mut self,
        project: ProjectId,
        branch: String,
        commit: String,
        cx: &mut Context<Self>,
    ) {
        let run = move |rt: &Runtime| rt.rebase_branch(project, &branch, &commit);
        self.move_head(project, "Not rebased.", cx, run, move |this, undo| {
            this.resets.entry(project).or_default().push(undo);
        });
    }

    /// See `Runtime::rebase_range`; on a worker thread.
    pub fn rebase_range(
        &self,
        project: ProjectId,
        onto: String,
    ) -> impl Future<Output = Result<orch_git::RebaseRange>> + use<> {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.rebase_range(project, &onto));
        async move { job.await.map_err(|e| anyhow!("{e}"))? }
    }

    /// Run an interactive rebase on a worker thread. Undone like a reset.
    pub fn rebase_steps(
        &mut self,
        project: ProjectId,
        range: orch_git::RebaseRange,
        new: Vec<orch_git::NewCommit>,
        cx: &mut Context<Self>,
    ) {
        let run = move |rt: &Runtime| rt.rebase_steps(project, &range, &new);
        self.move_head(project, "Not rebased.", cx, run, move |this, undo| {
            this.resets.entry(project).or_default().push(undo);
        });
    }

    /// See `Runtime::rewrite`; on a worker thread.
    pub fn rewrite(
        &self,
        project: ProjectId,
        commit: String,
    ) -> impl Future<Output = Result<orch_git::Rewrite>> + use<> {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.rewrite(project, &commit));
        async move { job.await.map_err(|e| anyhow!("{e}"))? }
    }

    /// How many tasks have work that started from `branch` and is not merged yet.
    pub fn tasks_under_way_from(&self, project: ProjectId, branch: &str) -> usize {
        self.tasks_of(project)
            .into_iter()
            .filter(|t| matches!(t.state, TaskState::Running | TaskState::Review))
            .filter(|t| t.base.as_deref() == Some(branch))
            .count()
    }

    /// The second half of a pull, after the fetch (`fetch.rs`), on a worker thread.
    pub fn merge_upstream(&mut self, project: ProjectId, branch: String, cx: &mut Context<Self>) {
        let run = move |rt: &Runtime| rt.merge_upstream(project, &branch);
        self.move_head(project, "Not pulled.", cx, run, |_, ()| {});
    }

    /// Discard every uncommitted change in the project folder. Undone like a reset.
    pub fn discard_changes(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let run = move |rt: &Runtime| rt.discard_changes(project);
        self.move_head(project, "Not discarded.", cx, run, move |this, undo| {
            this.resets.entry(project).or_default().extend(undo);
        });
    }

    /// The last reset in `project`, while its branch is still where the reset put it.
    pub fn last_reset(&self, project: ProjectId, branch: &str, head: &str) -> Option<&ResetUndo> {
        let last = self.resets.get(&project)?.last()?;
        (last.branch == branch && last.to == head).then_some(last)
    }

    /// Take the last reset in `project` back.
    pub fn undo_reset(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(undo) = self.resets.get(&project).and_then(|r| r.last()).cloned() else {
            return;
        };
        let run = move |rt: &Runtime| rt.undo_reset(project, &undo);
        self.move_head(project, "Not undone.", cx, run, move |this, ()| {
            this.resets.entry(project).or_default().pop();
        });
    }

    /// One change of what is checked out at a time. `failed` starts the message of a refused one.
    /// `done` takes in the result.
    fn move_head<T: Send + 'static>(
        &mut self,
        project: ProjectId,
        failed: &'static str,
        cx: &mut Context<Self>,
        run: impl FnOnce(&Runtime) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, T) + 'static,
    ) {
        if self.switching.is_some() {
            return;
        }
        self.switching = Some(project);
        self.switch_error = None;
        cx.emit(ModelEvent::BranchSwitch);
        let rt = self.rt.clone();
        let job = self.tokio.spawn_blocking(move || run(&rt));
        cx.spawn(async move |this, cx| {
            let res = match job.await {
                Ok(res) => res,
                Err(e) => Err(anyhow!("{e}")),
            };
            let _ = this.update(cx, |this, cx| {
                this.switching = None;
                match res {
                    Ok(res) => done(this, res),
                    Err(e) => {
                        let e = format!("{failed} {}", switch_error(&e));
                        this.switch_error = Some((project, e));
                    }
                }
                cx.emit(ModelEvent::BranchSwitch);
                this.repo_changed(project, cx);
            });
        })
        .detach();
    }

    /// Tag a commit, on a worker thread: signing the tag may ask for a passphrase.
    pub fn create_tag(
        &self,
        project: ProjectId,
        name: String,
        commit: String,
        message: String,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.create_tag(project, &name, &commit, &message));
        async move {
            match job.await {
                Ok(res) => res.map_err(|e| switch_error(&e)),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    /// See `Runtime::branch_loss`; on a worker thread.
    pub fn branch_loss(
        &self,
        project: ProjectId,
        local: Option<String>,
        remote: Option<String>,
    ) -> impl Future<Output = Result<orch_git::BranchLoss>> + use<> {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.branch_loss(project, local.as_deref(), remote.as_deref()));
        async move { job.await.map_err(|e| anyhow!("{e}"))? }
    }

    /// Delete a branch here only, on a worker thread.
    pub fn delete_branch(
        &self,
        project: ProjectId,
        name: String,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.delete_branch(project, &name));
        async move {
            match job.await {
                Ok(res) => res.map_err(|e| switch_error(&e)),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    /// Delete a tag here only, on a worker thread.
    pub fn delete_tag(
        &self,
        project: ProjectId,
        name: String,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.delete_tag(project, &name));
        async move {
            match job.await {
                Ok(res) => res.map_err(|e| switch_error(&e)),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    /// See `Runtime::hard_reset_loss`; on a worker thread.
    pub fn hard_reset_loss(
        &self,
        project: ProjectId,
        commit: String,
    ) -> impl Future<Output = Result<orch_runtime::ResetLoss>> + use<> {
        let rt = self.rt.clone();
        let job = self
            .tokio
            .spawn_blocking(move || rt.hard_reset_loss(project, &commit));
        async move { job.await.map_err(|e| anyhow!("{e}"))? }
    }

    /// The project whose branch is being switched or reset.
    pub fn switching(&self) -> Option<ProjectId> {
        self.switching
    }

    /// Why the last switch or reset failed, if it was in `project`.
    pub fn switch_error(&self, project: ProjectId) -> Option<String> {
        let (p, e) = self.switch_error.as_ref()?;
        (*p == project).then(|| e.clone())
    }

    pub fn dismiss_switch_error(&mut self, cx: &mut Context<Self>) {
        self.switch_error = None;
        cx.emit(ModelEvent::BranchSwitch);
    }

    /// The files a task changes and how much ([`Runtime::diff_stat`]), on a worker thread.
    pub fn diff_stat_async(
        &self,
        id: TaskId,
    ) -> impl std::future::Future<Output = Result<Vec<orch_git::DiffStat>>> + 'static {
        let rt = self.rt.clone();
        let job = self.tokio.spawn_blocking(move || rt.diff_stat(id));
        async move { job.await.map_err(|e| anyhow!("diff failed: {e}"))? }
    }

    /// The scope's "Research project" setting.
    pub fn research(&self, scope: impl Into<Scope>) -> bool {
        self.rt.research(scope)
    }

    pub fn set_research(&mut self, scope: Scope, on: bool, cx: &mut Context<Self>) -> Result<()> {
        self.rt.set_research(scope, on)?;
        // The Projects view shows the results of research projects.
        cx.emit(ModelEvent::ProjectsChanged);
        cx.notify();
        Ok(())
    }

    /// The scope's "Allow auto-merge when no conflicts" setting.
    pub fn auto_merge(&self, scope: impl Into<Scope>) -> bool {
        self.rt.auto_merge(scope)
    }

    /// Turn auto-merge on or off. Turning it on also approves the merges of the scope's tasks
    /// that are waiting for the user, since they would have merged on their own.
    pub fn set_auto_merge(&mut self, scope: Scope, on: bool, cx: &mut Context<Self>) -> Result<()> {
        self.rt.set_auto_merge(scope, on)?;
        if on {
            let waiting: Vec<TaskId> = self
                .pending_merges
                .keys()
                .filter(|t| {
                    self.tasks.get(t).is_some_and(|t| {
                        self.rt.decides_merge(scope, t) && self.rt.merges_unasked(t)
                    })
                })
                .copied()
                .collect();
            for id in waiting {
                self.answer_merge(id, true, cx);
            }
        }
        cx.notify();
        Ok(())
    }

    /// The scope's "Fast-forward when possible" setting.
    pub fn fast_forward(&self, scope: impl Into<Scope>) -> bool {
        self.rt.fast_forward(scope)
    }

    pub fn set_fast_forward(
        &mut self,
        scope: Scope,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.rt.set_fast_forward(scope, on)?;
        cx.notify();
        Ok(())
    }

    /// The scope's "Tell the orchestrator when a task finishes" setting.
    pub fn tell_orchestrator(&self, scope: impl Into<Scope>) -> bool {
        self.rt.tell_orchestrator(scope)
    }

    pub fn set_tell_orchestrator(
        &mut self,
        scope: Scope,
        on: bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.rt.set_tell_orchestrator(scope, on)?;
        cx.notify();
        Ok(())
    }

    /// Answer a pending merge request from the orchestrator.
    pub fn answer_merge(&mut self, id: TaskId, approve: bool, cx: &mut Context<Self>) {
        if let Some(reply) = self.pending_merges.remove(&id) {
            let _ = reply.send(approve);
            cx.emit(ModelEvent::TaskChanged(id));
            cx.notify();
        }
    }

    /// Run a core call inside the tokio runtime context (it may spawn tasks).
    fn enter<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let _g = self.tokio.enter();
        f()
    }
}

/// The task to select, with its project, now that `view` is the displayed center tab:
/// that of a thread or of a task's diff. `None` to leave the selection as it is: the tab
/// belongs to no task, the task is unknown (deleted, or not loaded) or of a project that
/// is not among those `shown`, or it is selected already with no commit selected.
fn task_to_select(
    view: &CenterView,
    project_of: impl Fn(TaskId) -> Option<ProjectId>,
    shown: &[ProjectId],
    selected: Option<TaskId>,
    commit_selected: bool,
) -> Option<(TaskId, ProjectId)> {
    let task = match view {
        CenterView::Thread(task) | CenterView::Target(OpenTarget::TaskDiff { task }) => *task,
        CenterView::Target(_) => return None,
    };
    let project = project_of(task).filter(|p| shown.contains(p))?;
    (selected != Some(task) || commit_selected).then_some((task, project))
}

/// The name of `repo` while `selected` has several repositories, so that each has to be
/// named; `None` for a project with one, whatever it is inside.
fn repo_beside(selected: Option<&Workspace>, repo: &Project) -> Option<String> {
    selected
        .filter(|w| w.projects.len() > 1)
        .map(|_| repo.name.clone())
}

fn numbered(number: u32, repo: Option<String>) -> String {
    match repo {
        Some(repo) => format!("{repo} #{number}"),
        None => format!("#{number}"),
    }
}

/// The workspace a repository belongs to: the selected one if it holds it, else the first
/// that does. Old data may have it in several.
fn home_of(
    project: ProjectId,
    workspaces: &[Workspace],
    selected: Option<WorkspaceId>,
) -> Option<WorkspaceId> {
    let holds = |w: &&Workspace| w.projects.contains(&project);
    workspaces
        .iter()
        .filter(holds)
        .find(|w| Some(w.id) == selected)
        .or_else(|| workspaces.iter().find(holds))
        .map(|w| w.id)
}

/// Every workspace, then every project that is in none.
fn scopes(workspaces: &[Workspace], projects: &[ProjectId]) -> Vec<Scope> {
    let alone = projects
        .iter()
        .filter(|p| !workspaces.iter().any(|w| w.projects.contains(p)));
    workspaces
        .iter()
        .map(|w| Scope::Workspace(w.id))
        .chain(alone.map(|p| Scope::Project(*p)))
        .collect()
}

/// What an orchestrator is told it works on. With one repository that is a project, whatever
/// it is inside.
fn subject(name: String, mut repos: Vec<Project>) -> Option<Subject> {
    match repos.len() {
        0 => None,
        1 => {
            let repo = repos.remove(0);
            Some(Subject::Project(Project { name, ..repo }))
        }
        _ => Some(Subject::Workspace { name, repos }),
    }
}

/// How many of the tasks are worked on, are reviewed by the orchestrator, and wait for the
/// user. Each comes with its lane and, in review, how that stands.
fn activity(tasks: impl Iterator<Item = (Lane, Option<Review>)>) -> Option<String> {
    let tasks: Vec<_> = tasks.collect();
    let working = tasks.iter().filter(|(l, _)| *l == Lane::Working).count();
    let in_review = tasks
        .iter()
        .filter(|(l, r)| l.wants_someone() && !waits(*l, *r))
        .count();
    let parts: Vec<String> = [
        (working, "working"),
        (in_review, "in review"),
        (waiting(tasks.into_iter()), "waiting"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

/// How many of the tasks wait for the user.
fn waiting(tasks: impl Iterator<Item = (Lane, Option<Review>)>) -> usize {
    tasks.filter(|(l, r)| waits(*l, *r)).count()
}

/// Whether the task waits for the user. One in review does not while its orchestrator sees to
/// it, nor a failed one that the orchestrator is being told of (see [`AppModel::review`]).
fn waits(lane: Lane, review: Option<Review>) -> bool {
    match lane {
        Lane::InReview | Lane::NeedsYou => review.is_none_or(Review::waits_for_user),
        lane => lane.wants_someone(),
    }
}

/// Board lane for a task, derived from state (see docs/ui-design.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    Queued,
    Working,
    NeedsYou,
    InReview,
    ReadyToMerge,
    Done,
}

impl Lane {
    pub const ALL: [Lane; 6] = [
        Lane::Queued,
        Lane::Working,
        Lane::NeedsYou,
        Lane::InReview,
        Lane::ReadyToMerge,
        Lane::Done,
    ];

    pub fn of(task: &Task, model: &AppModel) -> Lane {
        // A worker waits for credentials that only the user can enter.
        if task.state == TaskState::Running && model.credential_request(task.id).is_some() {
            return Lane::NeedsYou;
        }
        Self::of_state(task, model.merge_pending(task.id))
    }

    fn of_state(task: &Task, merge_pending: bool) -> Lane {
        if merge_pending {
            return Lane::ReadyToMerge;
        }
        match task.state {
            TaskState::Note | TaskState::Backlog => Lane::Queued,
            TaskState::Running => Lane::Working,
            TaskState::Failed => Lane::NeedsYou,
            TaskState::Review => Lane::InReview,
            TaskState::Done | TaskState::Cancelled => Lane::Done,
        }
    }

    /// Whether someone has to review, merge or help: the user, or for a review maybe the
    /// orchestrator (see [`Review::waits_for_user`]).
    pub fn wants_someone(self) -> bool {
        matches!(self, Lane::NeedsYou | Lane::InReview | Lane::ReadyToMerge)
    }

    pub fn title(self) -> &'static str {
        match self {
            Lane::Queued => "Queued",
            Lane::Working => "Working",
            Lane::NeedsYou => "Needs you",
            Lane::InReview => "In review",
            Lane::ReadyToMerge => "Ready to merge",
            Lane::Done => "Done",
        }
    }
}

/// What git says about a failed switch, without the command and its prefixes.
fn switch_error(e: &anyhow::Error) -> String {
    let Some(orch_git::GitError::Command { stderr, .. }) = e.downcast_ref::<orch_git::GitError>()
    else {
        return format!("{e:#}");
    };
    let text: Vec<&str> = stderr
        .lines()
        .map(|l| {
            let l = l.trim();
            l.strip_prefix("error: ")
                .or_else(|| l.strip_prefix("fatal: "))
                .unwrap_or(l)
        })
        .filter(|l| !l.is_empty() && *l != "Aborting" && !l.starts_with("hint:"))
        .collect();
    text.join("\n")
}

/// Whether `e` says the folder is not a git repository.
pub fn is_not_a_repo(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        matches!(
            c.downcast_ref::<orch_git::GitError>(),
            Some(orch_git::GitError::NotARepo(_))
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str) -> Project {
        Project {
            id: ProjectId::new(),
            name: name.into(),
            root: format!("/nowhere/{name}").into(),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        }
    }

    fn workspace(name: &str, projects: &[&Project]) -> Workspace {
        Workspace {
            id: WorkspaceId::new(),
            name: name.into(),
            projects: projects.iter().map(|p| p.id).collect(),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        }
    }

    /// Skipping the user's approval: only as the settings of the project say that the task's
    /// repository is part of now.
    #[test]
    fn a_merge_is_asked_for_unless_the_tasks_scope_allows_auto_merge() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let rt = Runtime::new(store.clone(), EventBus::default(), vec![]);
        let project = repo("api");
        store.upsert_project(&project).unwrap();
        let [shop, blog] = ["shop", "blog"].map(|n| workspace(n, &[&project]));
        let now = chrono::Utc::now();
        let mut task = Task {
            id: TaskId::new(),
            project_id: project.id,
            number: 1,
            title: "t".into(),
            description: String::new(),
            agent: "a".into(),
            mode: orch_core::model::AgentMode::Headless,
            state: TaskState::Review,
            branch: None,
            worktree: None,
            session_id: None,
            depends_on: vec![],
            result: None,
            error: None,
            cost_usd: None,
            tokens: None,
            merged_commit: None,
            merged_from: None,
            held: false,
            base: None,
            model: None,
            difficulty: None,
            workspace_id: None,
            note: None,
            created_at: now,
            updated_at: now,
        };
        let (tx, mut asked) = mpsc::unbounded_channel();
        let approver = UiApprover { tx, rt: rt.clone() };
        let mut unasked = |task: &Task| {
            let _approval = approver.approve(task);
            asked.try_recv().is_err()
        };
        let elsewhere = Some(WorkspaceId::new());
        let allow = |alone: bool, in_shop: bool, in_blog: bool| {
            rt.set_auto_merge(project.id, alone).unwrap();
            rt.set_auto_merge(shop.id, in_shop).unwrap();
            rt.set_auto_merge(blog.id, in_blog).unwrap();
        };

        // In no project with several repositories: its own setting.
        for on in [true, false] {
            allow(on, !on, !on);
            for made_in in [None, Some(shop.id), elsewhere] {
                task.workspace_id = made_in;
                assert_eq!(unasked(&task), on, "alone, made in {made_in:?}");
            }
        }
        // In one: that one's, wherever the task was made. Its own has no effect.
        store.upsert_workspace(&shop).unwrap();
        for on in [true, false] {
            allow(!on, on, !on);
            for made_in in [None, Some(shop.id), Some(blog.id), elsewhere] {
                task.workspace_id = made_in;
                assert_eq!(unasked(&task), on, "in shop, made in {made_in:?}");
            }
        }
        // In several (old data): the one it was made in, else only if all allow it.
        store.upsert_workspace(&blog).unwrap();
        for (in_shop, in_blog) in [(true, false), (false, true), (true, true), (false, false)] {
            allow(true, in_shop, in_blog);
            task.workspace_id = Some(shop.id);
            assert_eq!(unasked(&task), in_shop);
            task.workspace_id = Some(blog.id);
            assert_eq!(unasked(&task), in_blog);
            for made_in in [None, elsewhere] {
                task.workspace_id = made_in;
                assert_eq!(unasked(&task), in_shop && in_blog, "{in_shop} {in_blog}");
            }
        }
    }

    #[test]
    fn a_repository_in_a_project_with_several_has_no_card_of_its_own() {
        let [api, web, blog] = ["api", "web", "blog"].map(repo);
        let shop = workspace("Shop", &[&api, &web]);
        assert_eq!(
            scopes(std::slice::from_ref(&shop), &[api.id, web.id, blog.id]),
            [Scope::Workspace(shop.id), Scope::Project(blog.id)]
        );
    }

    #[test]
    fn selecting_a_repository_selects_the_project_it_is_in() {
        let [api, web, blog] = ["api", "web", "blog"].map(repo);
        let shop = workspace("Shop", &[&api, &web]);
        let other = workspace("Other", &[&api]);
        let all = [shop.clone(), other.clone()];
        assert_eq!(home_of(web.id, &all, None), Some(shop.id));
        assert_eq!(home_of(blog.id, &all, Some(shop.id)), None);
        // In several: the selected one if it holds it, else the first.
        assert_eq!(home_of(api.id, &all, Some(other.id)), Some(other.id));
        assert_eq!(
            home_of(api.id, &all, Some(WorkspaceId::new())),
            Some(shop.id)
        );
    }

    #[test]
    fn with_one_repository_left_nothing_names_it() {
        let [api, web] = ["api", "web"].map(repo);
        let mut shop = workspace("Shop", &[&api, &web]);
        assert_eq!(numbered(3, repo_beside(Some(&shop), &api)), "api #3");
        shop.projects.truncate(1);
        assert_eq!(numbered(3, repo_beside(Some(&shop), &api)), "#3");
        assert_eq!(numbered(3, repo_beside(None, &api)), "#3");
        // Its orchestrator is told of a project, under the project's name.
        let Some(Subject::Project(p)) = subject("Shop".into(), vec![api.clone()]) else {
            panic!("not a project");
        };
        assert_eq!((p.name.as_str(), p.root), ("Shop", api.root.clone()));
        let two = subject("Shop".into(), vec![api, web]);
        assert!(matches!(two, Some(Subject::Workspace { .. })));
    }

    #[test]
    fn a_displayed_task_tab_selects_its_task() {
        let (project, elsewhere) = (ProjectId::new(), ProjectId::new());
        let [task, other, foreign, unknown] = [(); 4].map(|_| TaskId::new());
        let project_of = |id| {
            if id == foreign {
                Some(elsewhere)
            } else {
                (id != unknown).then_some(project)
            }
        };
        let pick = |view: CenterView, selected, commit| {
            task_to_select(&view, project_of, &[project], selected, commit)
        };
        let thread = CenterView::Thread;
        let diff = |task| CenterView::Target(OpenTarget::TaskDiff { task });
        let found = Some((task, project));

        for view in [thread(task), diff(task)] {
            assert_eq!(pick(view.clone(), None, false), found);
            assert_eq!(pick(view.clone(), Some(other), false), found);
            assert_eq!(pick(view.clone(), Some(task), false), None);
            // A selected commit gives way, also to the task that was selected before it.
            assert_eq!(pick(view.clone(), None, true), found);
            assert_eq!(pick(view, Some(task), true), found);
        }
        for target in [
            OpenTarget::Board,
            OpenTarget::History { project },
            OpenTarget::Stats { project },
            OpenTarget::ProjectSettings { project },
            OpenTarget::WorkingDiff {
                project,
                path: None,
            },
            OpenTarget::Kept {
                task,
                path: "shot.png".into(),
            },
        ] {
            let view = CenterView::Target(target);
            assert_eq!(pick(view.clone(), Some(other), false), None, "{view:?}");
            assert_eq!(pick(view, None, true), None);
        }
        // Deleted or not loaded yet, or of a project that is not shown.
        for gone in [unknown, foreign] {
            assert_eq!(pick(thread(gone), Some(other), false), None);
            assert_eq!(pick(diff(gone), None, true), None);
        }
    }

    /// Tasks without an orchestrator's word on them.
    fn plain(lanes: &[Lane]) -> impl Iterator<Item = (Lane, Option<Review>)> {
        lanes.iter().map(|l| (*l, None))
    }

    #[test]
    fn activity_counts_working_and_waiting_tasks() {
        let text = |lanes: &[Lane]| activity(plain(lanes));
        assert_eq!(text(&[]), None);
        assert_eq!(text(&[Lane::Queued, Lane::Done]), None);
        assert_eq!(text(&[Lane::Working]).as_deref(), Some("1 working"));
        assert_eq!(
            text(&[Lane::InReview, Lane::NeedsYou, Lane::ReadyToMerge]).as_deref(),
            Some("3 waiting")
        );
        assert_eq!(
            text(&[Lane::Working, Lane::InReview]).as_deref(),
            Some("1 working \u{b7} 1 waiting")
        );
    }

    #[test]
    fn a_failed_task_the_orchestrator_is_told_of_does_not_wait_for_the_user() {
        let failed = |r| [(Lane::NeedsYou, r)].into_iter();
        assert_eq!(waiting(failed(None)), 1);
        assert_eq!(waiting(failed(Some(Review::Queued))), 0);
        let merge = [(Lane::ReadyToMerge, Some(Review::Queued))];
        assert_eq!(waiting(merge.into_iter()), 1, "only the user can approve");
    }

    #[test]
    fn a_review_the_orchestrator_sees_to_does_not_wait_for_the_user() {
        let review = |r| (Lane::InReview, Some(r));
        let calm = [review(Review::Reviewing), review(Review::Queued)];
        assert_eq!(waiting(calm.into_iter()), 0);
        assert_eq!(activity(calm.into_iter()).as_deref(), Some("2 in review"));
        let all = [
            (Lane::Working, None),
            review(Review::Reviewing),
            review(Review::Idle),
            review(Review::NoOrchestrator),
        ];
        assert_eq!(waiting(all.into_iter()), 2);
        assert_eq!(
            activity(all.into_iter()).as_deref(),
            Some("1 working \u{b7} 1 in review \u{b7} 2 waiting")
        );
    }

    #[test]
    fn only_tasks_that_need_the_user_are_waiting() {
        assert_eq!(waiting(plain(&[])), 0);
        let idle = [Lane::Queued, Lane::Working, Lane::Done];
        assert_eq!(waiting(plain(&idle)), 0);
        assert_eq!(waiting(plain(&Lane::ALL)), 3);
    }

    #[test]
    fn a_failed_switch_reads_like_a_sentence() {
        let e = anyhow::Error::from(orch_git::GitError::Command {
            args: "switch --no-guess main".into(),
            stderr: "error: Your local changes to the following files would be overwritten by \
                     checkout:\n\tREADME.md\nPlease commit your changes or stash them before you \
                     switch branches.\nAborting"
                .into(),
        });
        assert_eq!(
            switch_error(&e),
            "Your local changes to the following files would be overwritten by checkout:\n\
             README.md\nPlease commit your changes or stash them before you switch branches."
        );
    }
}
