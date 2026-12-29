//! Task lifecycle: creates worktrees, runs worker agents, records their events and
//! moves tasks through the state machine. Shared by the MCP server and the UI.

pub mod credentials;
mod explain;
pub mod kept;
pub mod mentions;
mod owner;
mod projects;
mod research;
mod takeover;

pub use explain::Explanation;
pub use projects::folder_name;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Local, Utc};
use orch_agents::models::{Models, claude_name, list_models};
use orch_agents::{AgentAdapter, RunRequest, adapter_for};
use orch_core::bus::{BusEvent, EventBus};
use orch_core::model::{
    AgentEvent, AgentEventKind, AgentMode, AgentSpec, Difficulty, Note, NoteKind, Project,
    ProjectId, Scope, Task, TaskId, TaskState, Workspace, WorkspaceId,
};
use orch_core::store::{Change, Run, Store};
use orch_core::task_engine::{self, TaskAction};
use orch_git::{
    BranchLoss, Branches, DiffStat, MergeOutcome, NewCommit, RebaseRange, Repo, ResetMode,
    ResetUndo, Rewrite, SwitchTo,
};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

/// Folder inside each project repo holding task worktrees. Kept out of git via info/exclude.
pub const WORK_DIR: &str = ".halyard";
const STDERR_TAIL_LINES: usize = 20;

/// Parameters for a new task.
#[derive(Debug, Clone)]
pub struct NewTask {
    pub title: String,
    pub description: String,
    /// Agent name; must exist in the runtime's agent list.
    pub agent: String,
    /// Defaults to the agent's configured mode.
    pub mode: Option<AgentMode>,
    pub depends_on: Vec<TaskId>,
    /// The model to run on; must be one the agent's CLI accepts. `None`: the AI's model for
    /// the task's difficulty, else its default model, else the CLI's default.
    pub model: Option<String>,
    /// How demanding the task is; picks the AI's model for it when `model` is `None`.
    pub difficulty: Option<Difficulty>,
    /// The workspace whose orchestrator creates the task (`None`: the project's own).
    pub workspace: Option<WorkspaceId>,
    /// The user's note that becomes this task; it keeps its number.
    pub note: Option<TaskId>,
    /// Hold the task back: nothing starts it until [`Runtime::release_task`].
    pub held: bool,
}

struct Running {
    cancel: Option<oneshot::Sender<()>>,
}

/// The right to start one task, see [`Runtime::claim`]; given up when dropped.
struct Claim<'a> {
    launching: &'a Mutex<HashSet<TaskId>>,
    id: TaskId,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.launching
            .lock()
            .expect("launching lock")
            .remove(&self.id);
    }
}

pub struct Runtime {
    store: Arc<Store>,
    bus: EventBus,
    agents: RwLock<Vec<AgentSpec>>,
    running: Mutex<HashMap<TaskId, Running>>,
    /// Tasks a start is under way for.
    launching: Mutex<HashSet<TaskId>>,
    /// Model lists by agent name, read from the CLIs once.
    models: Mutex<HashMap<String, Models>>,
    /// Serializes state changes per runtime (simple and sufficient for a desktop app).
    state_lock: Mutex<()>,
    /// Held while a merge or a branch switch changes a project's main working tree.
    tree_lock: Mutex<()>,
    /// Marks this process as alive; set by [`Runtime::recover`].
    owner: OnceLock<owner::Owner>,
    credentials: credentials::Credentials,
}

/// The error of a task whose Halyard ended during its run.
pub const INTERRUPTED: &str = "Interrupted: Halyard closed while the agent was working. Retry \
    starts the task again; what the agent changed so far is still in its worktree.";

/// Said when a task's files contain a value of a credential set.
fn leak_warning(files: &[String]) -> String {
    format!(
        "a value of your credentials for test environments is in: {}. It must not go into the repository, so \
         Halyard did not commit or merge this. Have the agent remove the value (from its commits, \
         too, by rewriting them) and read it from the environment instead",
        list_some(files, 8)
    )
}

/// Settings key of an AI's default model.
fn default_model_key(agent: &str) -> String {
    format!("agent.{agent}.default_model")
}

/// Settings key of an AI's model for tasks of one difficulty.
fn difficulty_model_key(agent: &str, d: Difficulty) -> String {
    format!("agent.{agent}.model.{}", d.as_str())
}

/// Settings names (see [`Scope::key`]) of what a project or workspace can set: the AIs that may
/// take its tasks (comma separated; unset: all), the AI they go to unless the user names
/// another, "Allow auto-merge when no conflicts", "Research project", "Fast-forward when
/// possible" (unset: on) and "Tell the orchestrator when a task finishes" (unset: on).
const WORKERS: &str = "workers";
const PREFERRED_WORKER: &str = "preferred_worker";
const AUTO_MERGE: &str = "auto_merge";
const RESEARCH: &str = "research";
const FAST_FORWARD: &str = "fast_forward";
const TELL_ORCHESTRATOR: &str = "tell_orchestrator";

/// Settings names (see [`Scope::key`]) of the handoff note, when it was saved (RFC 3339) and
/// the scope's own wrap-up request (unset: [`default_wrap_up`]).
const HANDOFF: &str = "handoff";
const HANDOFF_AT: &str = "handoff_at";
const WRAP_UP: &str = "wrap_up";

/// Asks a task's agent to say which step it is at, for the progress on its card (the app
/// reads the lines). Not all CLIs have a to-do list in this mode, but all can write a line.
/// It names no app: grok went looking for that app's tools.
pub const STEP_RULES: &str = "\
The user watches how far you are. If the work takes more than two steps, split it into 3 to 7 short steps first. Whenever you begin a step, and before you do its work, write it as a line of its own in your reply: its number, the total and a few words. For example:\n\
Step 2/5: Run the tests\n\
Do this for every step, one at a time as you get there. Raise the total if more work turns up. These lines are plain text and need no tool. Do not mention them otherwise.";

/// What "Wrap up" asks the orchestrator, unless the project has its own text.
pub const DEFAULT_WRAP_UP: &str = "Wrap up this session: the user is about to close Halyard. \
1) Check that the work done in this session is reflected in the project's documentation \
(CLAUDE.md, ROADMAP.md, README and similar, whichever exist): what changed, new conventions, \
known issues. If something is missing or outdated, create an easy task for a worker to update \
it, check the result and merge it. Do not start other new work. \
2) Then call save_handoff with a note for the next session: what was done, what is open or \
half done (tasks in review, failed or not started) and why, decisions made and their reasons, \
and what to do next. Keep it short and concrete: the next orchestrator starts from this note. \
3) Tell the user in one line that the wrap-up is done.";

/// [`DEFAULT_WRAP_UP`] for a workspace, whose session may have touched several repositories.
pub const DEFAULT_WORKSPACE_WRAP_UP: &str = "Wrap up this session: the user is about to close \
Halyard. \
1) For every repository this session changed, check that the work is reflected in its \
documentation (CLAUDE.md, ROADMAP.md, README and similar, whichever exist): what changed, new \
conventions, known issues, and what the repositories expect of each other. If something is \
missing or outdated, create an easy task in that repository for a worker to update it, check \
the result and merge it. Do not start other new work. \
2) Then call save_handoff with a note for the next session, covering all repositories: what \
was done, what is open or half done (tasks in review, failed or not started) and why, changes \
merged in one repository that another still lacks, decisions made and their reasons, and what \
to do next. Keep it short and concrete: the next orchestrator starts from this note. \
3) Tell the user in one line that the wrap-up is done.";

/// What "Wrap up" asks when the user set no text of their own.
pub fn default_wrap_up(scope: Scope) -> &'static str {
    match scope {
        Scope::Project(_) => DEFAULT_WRAP_UP,
        Scope::Workspace(_) => DEFAULT_WORKSPACE_WRAP_UP,
    }
}

/// The orchestrator's note for its next session.
#[derive(Debug, Clone, PartialEq)]
pub struct Handoff {
    pub note: String,
    pub saved_at: DateTime<Utc>,
}

impl Runtime {
    pub fn new(store: Arc<Store>, bus: EventBus, agents: Vec<AgentSpec>) -> Arc<Self> {
        Arc::new(Self {
            store,
            bus,
            agents: RwLock::new(agents),
            running: Mutex::new(HashMap::new()),
            launching: Mutex::new(HashSet::new()),
            models: Mutex::new(HashMap::new()),
            state_lock: Mutex::new(()),
            tree_lock: Mutex::new(()),
            owner: OnceLock::new(),
            credentials: Default::default(),
        })
    }

    /// Call once at start, before any task runs. Tasks still marked as running whose Halyard is
    /// gone become failed, so they can be retried; an agent that outlived it is stopped first,
    /// or a retry would put a second one in the same worktree. Tasks of another Halyard that is
    /// running stay as they are. `dir` holds the lock files that tell the two apart. Returns
    /// the interrupted tasks.
    pub fn recover(&self, dir: &Path) -> Result<Vec<Task>> {
        if self.owner.get().is_none() {
            let _ = self.owner.set(owner::Owner::claim(dir)?);
        }
        let mut interrupted = Vec::new();
        for project in self.store.list_projects()? {
            for mut task in self.store.list_tasks(project.id)? {
                if task.state != TaskState::Running || self.is_running(task.id) {
                    continue;
                }
                // Without a record, the run is from a version that kept none.
                if let Some(run) = self.store.run(task.id)? {
                    if owner::is_alive(dir, &run.owner) {
                        continue;
                    }
                    if let Some((pid, started)) = &run.agent {
                        owner::stop(*pid, started);
                    }
                }
                self.interrupt(&mut task)?;
                interrupted.push(task);
            }
        }
        owner::sweep(dir);
        // Every task was read without an error: what no task owns can go.
        if let Some(base) = self.store.kept_dir() {
            kept::sweep(&base, |id| matches!(self.store.get_task(id), Ok(None)));
        }
        Ok(interrupted)
    }

    fn interrupt(&self, task: &mut Task) -> Result<()> {
        let error = INTERRUPTED.to_string();
        self.transition(task, TaskAction::Fail { error })?;
        let message = INTERRUPTED.into();
        self.emit(task.id, AgentEventKind::Error { message })
    }

    /// Call when Halyard quits: stops the agents of this process, which would otherwise go on
    /// without anyone recording what they do, and marks their tasks as interrupted. Waits
    /// until they ended, for a second at most; [`Runtime::recover`] catches the rest.
    pub fn shut_down(&self) {
        let runs: Vec<_> = self.running.lock().expect("running lock").drain().collect();
        let mut agents = Vec::new();
        for (id, mut run) in runs {
            // Fails for a task that finished just now: it keeps its result.
            if let Err(e) = self.task(id).and_then(|mut t| self.interrupt(&mut t)) {
                tracing::warn!(task = %id, "marking as interrupted failed: {e:#}");
            }
            if let Some(cancel) = run.cancel.take() {
                let _ = cancel.send(());
            }
            agents.extend(self.store.run(id).ok().flatten().and_then(|r| r.agent));
        }
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            agents.retain(|(pid, started)| owner::started_at(*pid).as_ref() == Some(started));
            if agents.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Record the run of `task` as this process's, with its agent's process once it runs.
    fn record_run(&self, task: TaskId, pid: Option<u32>) {
        let run = Run {
            owner: self.owner.get().map(|o| o.id.clone()).unwrap_or_default(),
            agent: pid.and_then(|p| Some((p, owner::started_at(p)?))),
        };
        if let Err(e) = self.store.set_run(task, &run) {
            tracing::warn!(%task, "recording the run failed: {e}");
        }
    }

    /// Where the pictures kept of a task are (see [`kept`]); none for a store in memory.
    pub fn kept_dir(&self, task: TaskId) -> Option<PathBuf> {
        Some(self.store.kept_dir()?.join(task.to_string()))
    }

    fn remove_kept(&self, task: TaskId) {
        if let Some(base) = self.store.kept_dir() {
            kept::remove(&base, task);
        }
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub fn bus(&self) -> &EventBus {
        &self.bus
    }

    pub fn agents(&self) -> Vec<AgentSpec> {
        self.agents.read().expect("agents lock").clone()
    }

    pub fn set_agents(&self, agents: Vec<AgentSpec>) {
        *self.agents.write().expect("agents lock") = agents;
        self.models.lock().expect("models lock").clear();
    }

    /// A global setting from the settings table.
    pub fn setting(&self, key: &str) -> Option<String> {
        self.store.setting(key).ok().flatten()
    }

    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        self.store.set_setting(key, value)?;
        Ok(())
    }

    /// The model an AI runs on when a task names none (set in Settings → AIs).
    pub fn default_model(&self, agent: &str) -> Option<String> {
        self.store.setting(&default_model_key(agent)).ok().flatten()
    }

    /// Set (or with `None` clear) an AI's default model. It must be one the CLI accepts.
    pub fn set_default_model(&self, agent: &str, model: Option<&str>) -> Result<()> {
        let model = model.map(str::trim).filter(|m| !m.is_empty());
        if let Some(m) = model {
            let models = self.models(agent)?;
            if !models.accepts(m) {
                bail!(
                    "{agent} has no model \"{m}\". It accepts: {}",
                    models.describe()
                );
            }
        }
        self.store.set_setting(&default_model_key(agent), model)?;
        Ok(())
    }

    /// The AI's model for tasks of difficulty `d`, if the user set one.
    pub fn difficulty_model(&self, agent: &str, d: Difficulty) -> Option<String> {
        self.setting(&difficulty_model_key(agent, d))
    }

    /// Set (or with `None` clear) the AI's model for tasks of difficulty `d`.
    pub fn set_difficulty_model(
        &self,
        agent: &str,
        d: Difficulty,
        model: Option<&str>,
    ) -> Result<()> {
        let model = model.map(str::trim).filter(|m| !m.is_empty());
        if let Some(m) = model {
            let models = self.models(agent)?;
            if !models.accepts(m) {
                bail!(
                    "{agent} has no model \"{m}\". It accepts: {}",
                    models.describe()
                );
            }
        }
        self.set_setting(&difficulty_model_key(agent, d), model)
    }

    /// The AIs that may take the scope's tasks, in the agent list's order. All of them
    /// unless the user narrowed it (names no longer configured are ignored).
    pub fn workers(&self, scope: impl Into<Scope>) -> Vec<String> {
        let all = self.agents().into_iter().map(|a| a.name);
        match self.setting(&scope.into().key(WORKERS)) {
            None => all.collect(),
            Some(list) => {
                let set: Vec<&str> = list.split(',').map(str::trim).collect();
                all.filter(|a| set.contains(&a.as_str())).collect()
            }
        }
    }

    /// Allow or disallow an AI for the scope's tasks. The last allowed AI cannot be removed.
    pub fn set_worker(&self, scope: impl Into<Scope>, agent: &str, allowed: bool) -> Result<()> {
        let scope = scope.into();
        let mut list = self.workers(scope);
        list.retain(|a| a != agent);
        if allowed {
            list.push(agent.to_string());
        } else if list.is_empty() {
            bail!("at least one AI must be allowed to take tasks");
        }
        let all: Vec<String> = self.agents().into_iter().map(|a| a.name).collect();
        let value = (!all.iter().all(|a| list.contains(a))).then(|| list.join(","));
        self.set_setting(&scope.key(WORKERS), value.as_deref())?;
        if !allowed && self.preferred_worker(scope).as_deref() == Some(agent) {
            self.set_preferred_worker(scope, None)?;
        }
        Ok(())
    }

    /// The AI the scope's tasks go to unless the user names another; it is always one of
    /// [`Runtime::workers`].
    pub fn preferred_worker(&self, scope: impl Into<Scope>) -> Option<String> {
        let scope = scope.into();
        let p = self.setting(&scope.key(PREFERRED_WORKER))?;
        self.workers(scope).contains(&p).then_some(p)
    }

    pub fn set_preferred_worker(&self, scope: impl Into<Scope>, agent: Option<&str>) -> Result<()> {
        let scope = scope.into();
        if let Some(a) = agent
            && !self.workers(scope).iter().any(|w| w == a)
        {
            bail!("{a} is not allowed to take these tasks");
        }
        self.set_setting(&scope.key(PREFERRED_WORKER), agent)
    }

    // ----- workspaces -----

    pub fn workspaces(&self) -> Vec<Workspace> {
        self.store.list_workspaces().unwrap_or_default()
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<Workspace> {
        self.workspaces().into_iter().find(|w| w.id == id)
    }

    /// The projects of a scope, in the workspace's order; read fresh, so a change to the
    /// workspace applies at once. Empty for a removed scope.
    pub fn projects_in(&self, scope: impl Into<Scope>) -> Vec<Project> {
        let ids = match scope.into() {
            Scope::Project(id) => vec![id],
            Scope::Workspace(id) => self.workspace(id).map(|w| w.projects).unwrap_or_default(),
        };
        ids.into_iter()
            .filter_map(|id| self.project(id).ok())
            .collect()
    }

    // ----- handoff and wrap-up -----

    /// The handoff note the scope's last orchestrator session saved, if any.
    pub fn handoff(&self, scope: impl Into<Scope>) -> Option<Handoff> {
        let scope = scope.into();
        let note = self.setting(&scope.key(HANDOFF))?;
        let saved_at = self
            .setting(&scope.key(HANDOFF_AT))
            .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_else(Utc::now);
        Some(Handoff { note, saved_at })
    }

    /// Save the orchestrator's note for its next session (replaces the last one).
    pub fn save_handoff(&self, scope: impl Into<Scope>, note: &str) -> Result<Handoff> {
        let scope = scope.into();
        if self.projects_in(scope).is_empty() {
            bail!("this project was removed from Halyard");
        }
        let note = note.trim();
        if note.is_empty() {
            bail!("the handoff note is empty");
        }
        let saved_at = Utc::now();
        self.set_setting(&scope.key(HANDOFF), Some(note))?;
        self.set_setting(&scope.key(HANDOFF_AT), Some(&saved_at.to_rfc3339()))?;
        self.bus.publish(BusEvent::HandoffSaved(scope));
        Ok(Handoff {
            note: note.to_string(),
            saved_at,
        })
    }

    /// What "Wrap up" asks the scope's orchestrator.
    pub fn wrap_up_prompt(&self, scope: impl Into<Scope>) -> String {
        let scope = scope.into();
        self.setting(&scope.key(WRAP_UP))
            .unwrap_or_else(|| default_wrap_up(scope).to_string())
    }

    /// Set the scope's own wrap-up request; `None` or the default text: back to the default.
    pub fn set_wrap_up_prompt(&self, scope: impl Into<Scope>, text: Option<&str>) -> Result<()> {
        let scope = scope.into();
        let text = text
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != default_wrap_up(scope));
        self.set_setting(&scope.key(WRAP_UP), text)
    }

    /// The scope's unfinished work as Halyard sees it, one line each: tasks not done or
    /// cancelled, and uncommitted files. A workspace's lines start with the repository.
    pub fn open_work(&self, scope: impl Into<Scope>) -> Vec<String> {
        let scope = scope.into();
        let mut lines = Vec::new();
        for project in self.projects_in(scope) {
            let own = self.open_work_of(project.id);
            match scope {
                Scope::Project(_) => lines.extend(own),
                Scope::Workspace(_) => {
                    lines.extend(own.into_iter().map(|l| format!("{} {l}", project.name)))
                }
            }
        }
        lines
    }

    fn open_work_of(&self, project: ProjectId) -> Vec<String> {
        let mut tasks = self.store.list_tasks(project).unwrap_or_default();
        tasks.sort_by_key(|t| t.number);
        let mut lines: Vec<String> = tasks
            .iter()
            // Notes are told apart (see `session_context`).
            .filter(|t| {
                !matches!(
                    t.state,
                    TaskState::Done | TaskState::Cancelled | TaskState::Note
                )
            })
            .map(|t| {
                let state = match t.state {
                    TaskState::Backlog if t.held => "held back",
                    TaskState::Backlog => "not started",
                    TaskState::Running => "running",
                    TaskState::Review => "in review, not merged",
                    TaskState::Failed => "failed",
                    TaskState::Done | TaskState::Cancelled | TaskState::Note => "",
                };
                let branch = t
                    .branch
                    .as_deref()
                    .map(|b| format!(", branch {b}"))
                    .unwrap_or_default();
                format!("#{} {}: {state} ({}{branch})", t.number, t.title, t.agent)
            })
            .collect();
        let dirty = self.uncommitted_files(project).unwrap_or_default();
        if !dirty.is_empty() {
            lines.push(format!(
                "{} uncommitted file(s) in the project: {}",
                dirty.len(),
                list_some(&dirty, 8)
            ));
        }
        lines
    }

    /// What a new orchestrator session is told after its role: the instructions for research
    /// projects, and from the last session its handoff note and the open work Halyard knows
    /// of. `None` when there is nothing.
    pub fn session_context(&self, scope: impl Into<Scope>) -> Option<String> {
        let scope = scope.into();
        let mut parts = Vec::from_iter(self.research_rules(scope));
        if let Some(h) = self.handoff(scope) {
            parts.push(format!(
                "Handoff from the last session (saved {}):\n{}",
                h.saved_at.with_timezone(&Local).format("%-d %b %Y, %H:%M"),
                h.note
            ));
        }
        let notes = self.open_notes(scope);
        if !notes.is_empty() {
            let lines: Vec<String> = notes
                .iter()
                .map(|t| {
                    let repo = match scope {
                        Scope::Workspace(_) => self
                            .project(t.project_id)
                            .map(|p| format!("{} ", p.name))
                            .unwrap_or_default(),
                        Scope::Project(_) => String::new(),
                    };
                    let kind = note_kind(t);
                    format!("- {repo}#{} ({kind}): {}", t.number, t.title)
                })
                .collect();
            parts.push(format!(
                "The user's notes not planned yet (list_tasks has their text):\n{}",
                lines.join("\n")
            ));
        }
        let open = self.open_work(scope);
        if !open.is_empty() {
            parts.push(format!(
                "Open work Halyard knows of:\n{}",
                open.iter()
                    .map(|l| format!("- {l}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// Whether the orchestrator may merge the scope's reviewed tasks without asking the
    /// user. A merge that conflicts is still not made (see `Repo::merge`).
    pub fn auto_merge(&self, scope: impl Into<Scope>) -> bool {
        self.setting(&scope.into().key(AUTO_MERGE)).as_deref() == Some("true")
    }

    pub fn set_auto_merge(&self, scope: impl Into<Scope>, on: bool) -> Result<()> {
        self.set_setting(&scope.into().key(AUTO_MERGE), on.then_some("true"))
    }

    /// Whether the scope's work is collecting facts from the web instead of changing code:
    /// its orchestrator and its workers get other instructions (`research.rs`).
    pub fn research(&self, scope: impl Into<Scope>) -> bool {
        self.setting(&scope.into().key(RESEARCH)).as_deref() == Some("true")
    }

    pub fn set_research(&self, scope: impl Into<Scope>, on: bool) -> Result<()> {
        self.set_setting(&scope.into().key(RESEARCH), on.then_some("true"))
    }

    /// The research instructions for the scope's orchestrator, if it is for research.
    fn research_rules(&self, scope: Scope) -> Option<String> {
        if !self.research(scope) {
            return None;
        }
        let repos: Vec<String> = match scope {
            Scope::Project(_) => Vec::new(),
            Scope::Workspace(_) => self
                .projects_in(scope)
                .into_iter()
                .map(|p| p.name)
                .collect(),
        };
        Some(research::orchestrator_rules(&repos))
    }

    /// Whether merging a task fast-forwards the branch when it can (the default), rather
    /// than always making a merge commit.
    pub fn fast_forward(&self, scope: impl Into<Scope>) -> bool {
        self.setting(&scope.into().key(FAST_FORWARD)).as_deref() != Some("false")
    }

    pub fn set_fast_forward(&self, scope: impl Into<Scope>, on: bool) -> Result<()> {
        self.set_setting(&scope.into().key(FAST_FORWARD), (!on).then_some("false"))
    }

    /// Whether Halyard types a message to the scope's idle orchestrator when a task settles
    /// (the default).
    pub fn tell_orchestrator(&self, scope: impl Into<Scope>) -> bool {
        self.setting(&scope.into().key(TELL_ORCHESTRATOR))
            .as_deref()
            != Some("false")
    }

    pub fn set_tell_orchestrator(&self, scope: impl Into<Scope>, on: bool) -> Result<()> {
        self.set_setting(
            &scope.into().key(TELL_ORCHESTRATOR),
            (!on).then_some("false"),
        )
    }

    /// The models an agent's CLI accepts. The first call may run the CLI's list command
    /// (seconds); a list that could be read is kept, a failed read is tried again next time.
    pub fn models(&self, agent: &str) -> Result<Models> {
        if let Some(m) = self.models.lock().expect("models lock").get(agent) {
            return Ok(m.clone());
        }
        let models = list_models(&self.agent(agent)?);
        if models.unknown.is_none() {
            self.models
                .lock()
                .expect("models lock")
                .insert(agent.to_string(), models.clone());
        }
        Ok(models)
    }

    /// What people call `model` of `agent`: "Opus 5.6" for claude's "opus". Never runs the CLI:
    /// before its models were read (see [`Runtime::models`]) an alias stays as it is.
    pub fn model_label(&self, agent: &str, model: &str) -> String {
        match self.models.lock().expect("models lock").get(agent) {
            Some(m) => m.label(model),
            None => claude_name(model).unwrap_or_else(|| model.to_string()),
        }
    }

    fn agent(&self, name: &str) -> Result<AgentSpec> {
        self.agents()
            .into_iter()
            .find(|a| a.name == name)
            .ok_or_else(|| anyhow!("unknown agent '{name}'"))
    }

    pub fn project(&self, id: ProjectId) -> Result<Project> {
        self.store
            .get_project(id)?
            .ok_or_else(|| anyhow!("unknown project {id}"))
    }

    pub fn task(&self, id: TaskId) -> Result<Task> {
        self.store
            .get_task(id)?
            .ok_or_else(|| anyhow!("unknown task {id}"))
    }

    /// Register (or update) a project. Validates it is a git repo. A project Halyard does not
    /// have yet starts with auto-merge on.
    pub fn add_project(&self, project: Project) -> Result<Project> {
        let repo = Repo::open(&project.root)?;
        repo.ensure_excluded(&format!("{WORK_DIR}/"))?;
        let project = Project {
            root: repo.root().to_path_buf(),
            ..project
        };
        // Written here, not read as the default: turning it off leaves it unset, too.
        let settings = match self.store.get_project(project.id)? {
            Some(_) => vec![],
            None => vec![(
                Scope::from(project.id).key(AUTO_MERGE),
                Some("true".to_string()),
            )],
        };
        self.store.apply(&Change {
            projects: std::slice::from_ref(&project),
            settings: &settings,
            ..Change::default()
        })?;
        self.bus.publish(BusEvent::ProjectChanged(project.clone()));
        Ok(project)
    }

    /// Persist a new task in Backlog. Call [`Runtime::start_ready`] or [`Runtime::start_task`] to run it.
    pub fn create_task(&self, project_id: ProjectId, new: NewTask) -> Result<Task> {
        let project = self.project(project_id)?;
        let agent = self.agent(&new.agent)?;
        let scope = self.scope_for(project_id, new.workspace);
        let workers = self.workers(scope);
        if !workers.contains(&agent.name) {
            bail!(
                "{} may not take tasks here (the user's setting for this project). Allowed: {}",
                agent.name,
                workers.join(", ")
            );
        }
        for dep in &new.depends_on {
            let d = self
                .task(*dep)
                .with_context(|| format!("dependency {dep}"))?;
            if d.project_id != project_id && !self.share_workspace(d.project_id, project_id) {
                bail!("dependency {dep} belongs to a repository of another project");
            }
        }
        let model = new
            .model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());
        // No model named: the AI's model for the task's difficulty, else its default model
        // (both from Settings, checked when set).
        let (model, chosen) = match model {
            Some(m) => (Some(m), true),
            None => (
                new.difficulty
                    .and_then(|d| self.difficulty_model(&agent.name, d))
                    .or_else(|| self.default_model(&agent.name)),
                false,
            ),
        };
        if let Some(m) = &model
            && chosen
        {
            let models = self.models(&agent.name)?;
            if !models.accepts(m) {
                bail!(
                    "{} has no model \"{m}\". It accepts: {}",
                    agent.name,
                    models.describe()
                );
            }
        }
        let now = Utc::now();
        let mut task = Task {
            id: TaskId::new(),
            project_id,
            number: 0,
            title: new.title,
            description: new.description,
            agent: agent.name,
            mode: new.mode.unwrap_or(agent.mode),
            state: TaskState::Backlog,
            branch: None,
            worktree: None,
            session_id: None,
            depends_on: new.depends_on,
            result: None,
            error: None,
            cost_usd: None,
            tokens: None,
            merged_commit: None,
            merged_from: None,
            base: Repo::open(&project.root)?.branches()?.current,
            model,
            difficulty: new.difficulty,
            workspace_id: new.workspace,
            note: None,
            held: new.held,
            created_at: now,
            updated_at: now,
        };
        if let Some(id) = new.note {
            let _g = self.state_lock.lock().expect("state lock");
            // Read under the lock: the user may have edited or deleted the note.
            let note = self.open_note(id)?;
            if note.project_id != project_id {
                bail!("the note belongs to another repository");
            }
            task.id = note.id;
            task.number = note.number;
            task.note = note.note;
            task.created_at = note.created_at;
            task.state = task_engine::next_state(note.state, &TaskAction::Plan)?;
            self.store.update_task(&task)?;
            self.bus.publish(BusEvent::TaskChanged(task.clone()));
            return Ok(task);
        }
        task.number = self.store.insert_task(&task)?;
        self.bus.publish(BusEvent::TaskChanged(task.clone()));
        Ok(task)
    }

    fn share_workspace(&self, a: ProjectId, b: ProjectId) -> bool {
        self.workspaces()
            .iter()
            .any(|w| w.projects.contains(&a) && w.projects.contains(&b))
    }

    fn open_note(&self, id: TaskId) -> Result<Task> {
        let task = self
            .store
            .get_task(id)?
            .ok_or_else(|| anyhow!("the note was deleted"))?;
        if task.state != TaskState::Note {
            bail!("the note already became task #{}", task.number);
        }
        Ok(task)
    }

    /// Write down a bug or task for the orchestrator to plan. It waits as a note: nothing
    /// starts it before the orchestrator made it a task (`NewTask::note`).
    pub fn add_note(&self, project: ProjectId, note: Note) -> Result<Task> {
        let project = self.project(project)?;
        let note = checked_note(note)?;
        let now = Utc::now();
        let mut task = Task {
            id: TaskId::new(),
            project_id: project.id,
            number: 0,
            title: note.title.clone(),
            description: note.text.clone(),
            agent: String::new(),
            mode: AgentMode::Headless,
            state: TaskState::Note,
            branch: None,
            worktree: None,
            session_id: None,
            depends_on: Vec::new(),
            result: None,
            error: None,
            cost_usd: None,
            tokens: None,
            merged_commit: None,
            merged_from: None,
            base: None,
            model: None,
            difficulty: None,
            workspace_id: None,
            note: Some(note),
            held: false,
            created_at: now,
            updated_at: now,
        };
        task.number = self.store.insert_task(&task)?;
        self.bus.publish(BusEvent::TaskChanged(task.clone()));
        Ok(task)
    }

    /// Refused once the note became a task.
    pub fn edit_note(&self, id: TaskId, note: Note) -> Result<Task> {
        let note = checked_note(note)?;
        let _g = self.state_lock.lock().expect("state lock");
        let mut task = self.open_note(id)?;
        task.title = note.title.clone();
        task.description = note.text.clone();
        task.note = Some(note);
        task.updated_at = Utc::now();
        self.store.update_task(&task)?;
        self.bus.publish(BusEvent::TaskChanged(task.clone()));
        Ok(task)
    }

    /// Refused once the note became a task.
    pub fn delete_note(&self, id: TaskId) -> Result<()> {
        let _g = self.state_lock.lock().expect("state lock");
        self.open_note(id)?;
        self.store.delete_note(id)?;
        self.remove_kept(id);
        self.bus.publish(BusEvent::NoteDeleted(id));
        Ok(())
    }

    /// The notes of the scope the orchestrator has not planned yet, oldest first.
    pub fn open_notes(&self, scope: impl Into<Scope>) -> Vec<Task> {
        let mut notes: Vec<Task> = self
            .projects_in(scope.into())
            .iter()
            .flat_map(|p| self.store.list_tasks(p.id).unwrap_or_default())
            .filter(|t| t.state == TaskState::Note)
            .collect();
        notes.sort_by_key(|t| t.created_at);
        notes
    }

    /// Start every Backlog task of the project that is not held and whose dependencies are all
    /// met (see [`task_engine::dependency_met`]).
    /// Returns the started tasks. A task that another call is starting, or that left Backlog
    /// since it was listed, is skipped without a word.
    pub fn start_ready(self: &Arc<Self>, project_id: ProjectId) -> Result<Vec<Task>> {
        let tasks = self.store.list_tasks(project_id)?;
        let mut started = Vec::new();
        for t in tasks
            .iter()
            .filter(|t| t.state == TaskState::Backlog && !t.held)
        {
            let ready = t.depends_on.iter().all(|d| {
                self.task(*d)
                    .is_ok_and(|d| task_engine::dependency_met(t, &d))
            });
            if !ready {
                continue;
            }
            let Some(claim) = self.claim(t.id) else {
                continue;
            };
            if !self
                .task(t.id)
                .is_ok_and(|t| t.state == TaskState::Backlog && !t.held)
            {
                continue;
            }
            match self.start_claimed(&claim) {
                Ok(t) => started.push(t),
                // Still claimed, so no other start comes in between.
                Err(e) => self.start_failed(t.id, &e),
            }
        }
        Ok(started)
    }

    /// Ask for a Backlog task to run: ends its hold and starts it if its dependencies are
    /// met. Otherwise it waits in Backlog like any other task and starts when they are.
    pub fn release_task(self: &Arc<Self>, id: TaskId) -> Result<Task> {
        let project = {
            let _g = self.state_lock.lock().expect("state lock");
            let mut task = self.task(id)?;
            match task.state {
                TaskState::Backlog => {}
                TaskState::Note => bail!(
                    "#{} is a note, not a task: create a task from it first",
                    task.number
                ),
                state => bail!(
                    "#{} is {}; only a task in Backlog can be started",
                    task.number,
                    format!("{state:?}").to_lowercase()
                ),
            }
            if task.held {
                task.held = false;
                task.updated_at = Utc::now();
                self.store.update_task(&task)?;
                self.bus.publish(BusEvent::TaskChanged(task.clone()));
            }
            task.project_id
        };
        self.start_ready(project)?;
        self.task(id)
    }

    /// Why a start of [`Runtime::start_ready`] failed, on the task. It stays in Backlog (no
    /// legal transition) for a later start. Nothing is written on a task that has left Backlog
    /// (cancelled meanwhile).
    fn start_failed(&self, id: TaskId, error: &anyhow::Error) {
        let _g = self.state_lock.lock().expect("state lock");
        let Ok(mut task) = self.task(id) else { return };
        if task.state != TaskState::Backlog {
            return;
        }
        tracing::warn!(task = %id, "could not start: {error:#}");
        task.error = Some(format!("could not start: {error:#}"));
        task.updated_at = Utc::now();
        if self.store.update_task(&task).is_ok() {
            self.bus.publish(BusEvent::TaskChanged(task));
        }
    }

    /// Claim the start of a task, or `None` while another start of it is under way. Every
    /// start reads the task only once it has the claim, so it decides on the current state.
    /// The claim is no lock: git runs while it is held, and other tasks start meanwhile.
    fn claim(&self, id: TaskId) -> Option<Claim<'_>> {
        let mut launching = self.launching.lock().expect("launching lock");
        launching.insert(id).then(|| Claim {
            launching: &self.launching,
            id,
        })
    }

    /// [`Runtime::claim`] for a start the caller asked for, which hears why it was refused.
    fn claim_or_refuse(&self, id: TaskId) -> Result<Claim<'_>> {
        match self.claim(id) {
            Some(claim) => Ok(claim),
            None => bail!("#{} is already being started", self.task(id)?.number),
        }
    }

    /// Create the worktree (first run) and launch the agent with the task description.
    /// Refused, with nothing changed, while another start of the task is under way or when its
    /// state allows none.
    pub fn start_task(self: &Arc<Self>, id: TaskId) -> Result<Task> {
        let claim = self.claim_or_refuse(id)?;
        self.start_claimed(&claim)
    }

    fn start_claimed(self: &Arc<Self>, claim: &Claim<'_>) -> Result<Task> {
        let task = self.task(claim.id)?;
        let mut prompt = task.description.clone();
        if let Some(note) = self.workspace_note(&task) {
            prompt.push_str("\n\n");
            prompt.push_str(&note);
        }
        if let Some(note) = self.credentials_note(&task) {
            prompt.push_str("\n\n");
            prompt.push_str(&note);
        }
        self.launch(task, prompt, None)
    }

    /// The workspace's other projects, for a task its orchestrator created, while the
    /// workspace still has the task's own.
    fn siblings(&self, task: &Task) -> Vec<Project> {
        task.workspace_id
            .map(|w| self.projects_in(w))
            .filter(|projects| projects.iter().any(|p| p.id == task.project_id))
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.id != task.project_id)
            .collect()
    }

    /// Tells a workspace task's agent where the other repositories are and that they are
    /// only for reading.
    fn workspace_note(&self, task: &Task) -> Option<String> {
        let siblings = self.siblings(task);
        if siblings.is_empty() {
            return None;
        }
        let own = self.project(task.project_id).ok()?.name;
        let list = siblings
            .iter()
            .map(|p| format!("- {}: {}", p.name, p.root.display()))
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!(
            "Your working directory is a worktree of the repository \"{own}\": change files only \
             there. These repositories belong to the same product. Read them where you need to \
             know how they work, but never change, commit or run anything that writes in them:\n\
             {list}"
        ))
    }

    /// Send a follow-up message to a task in Review: resumes the agent's session.
    pub fn send_message(self: &Arc<Self>, id: TaskId, text: String) -> Result<Task> {
        let _claim = self.claim_or_refuse(id)?;
        let task = self.task(id)?;
        if task.state != TaskState::Review {
            bail!("task is {:?}; follow-ups need a task in review", task.state);
        }
        if self.masker(&task).is_some_and(|m| m.finds(text.as_bytes())) {
            bail!(
                "the message contains a value of your credentials, which the AI would \
                 save. Name the credential set instead"
            );
        }
        let session = task.session_id.clone();
        self.launch(task, text, session)
    }

    /// The caller holds the task's claim and read `task` after taking it.
    fn launch(
        self: &Arc<Self>,
        mut task: Task,
        prompt: String,
        resume: Option<String>,
    ) -> Result<Task> {
        // Before anything is made or recorded for the run.
        if task_engine::next_state(task.state, &TaskAction::Start).is_err() {
            bail!(
                "#{} is {}; it cannot be started",
                task.number,
                format!("{:?}", task.state).to_lowercase()
            );
        }
        if task.mode == AgentMode::Interactive {
            bail!("interactive tasks run in a terminal pane (not yet supported by the runtime)");
        }
        let project = self.project(task.project_id)?;
        let adapter = adapter_for(self.agent(&task.agent)?);
        let repo = Repo::open(&project.root)?;

        if task.worktree.is_none() {
            let branch = format!("halyard/{}", task.id.short());
            let path = project
                .root
                .join(WORK_DIR)
                .join("worktrees")
                .join(task.id.short());
            // The branch it was planned on, also when another one is checked out by now.
            let base = match task.base.take().filter(|b| repo.branch_exists(b)) {
                Some(b) => b,
                None => repo.current_branch()?,
            };
            repo.ensure_excluded(&format!("{WORK_DIR}/"))?;
            repo.create_worktree(&branch, &path, &base)?;
            task.branch = Some(branch);
            task.worktree = Some(path);
            // "HEAD": no branch is checked out.
            task.base = Some(base).filter(|b| b != "HEAD");
        }
        self.record_run(task.id, None);
        self.set_request(task.id, None);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        // In one step with the change to Running: a cancel either comes before, and the start
        // fails, or finds the run to stop.
        let now_running = self.transition_then(&mut task, TaskAction::Start, |id| {
            let run = Running {
                cancel: Some(cancel_tx),
            };
            self.running.lock().expect("running lock").insert(id, run);
        });
        if let Err(e) = now_running {
            self.keep_worktree(&task);
            return Err(e);
        }

        let cwd = task.worktree.clone().expect("worktree set above");
        let rules = if self.research(self.settings_scope(&task)) {
            format!("{}\n\n{STEP_RULES}", research::WORKER_RULES)
        } else {
            STEP_RULES.to_string()
        };
        let req = RunRequest {
            prompt: prompt.clone(),
            cwd,
            resume_session: resume,
            mcp_config: None,
            system_prompt: Some(rules),
            model: task.model.clone(),
            extra_dirs: self.siblings(&task).into_iter().map(|p| p.root).collect(),
        };
        self.emit(task.id, AgentEventKind::UserMessage { text: prompt })?;

        let rt = Arc::clone(self);
        let id = task.id;
        let acp = task.mode == AgentMode::Acp;
        tokio::spawn(async move {
            let outcome = if acp {
                rt.run_acp(id, adapter.as_ref(), &req, cancel_rx).await
            } else {
                rt.run_headless(id, adapter.as_ref(), &req, cancel_rx).await
            };
            rt.running.lock().expect("running lock").remove(&id);
            rt.revoke_credentials(id);
            if let Err(e) = rt.finish(id, outcome) {
                tracing::error!(task = %id, "finishing task failed: {e:#}");
            }
        });
        Ok(task)
    }

    /// Run the prompt in an ACP session (`AgentMode::Acp`): spawn the CLI's ACP server, talk
    /// JSON-RPC over its stdin/stdout, record its updates as events.
    async fn run_acp(
        &self,
        id: TaskId,
        adapter: &dyn AgentAdapter,
        req: &RunRequest,
        mut cancel: oneshot::Receiver<()>,
    ) -> RunOutcome {
        let Some(spec) = adapter.acp_command(req) else {
            return RunOutcome::Failed(format!(
                "{} has no ACP server; run it headless instead",
                adapter.spec().name
            ));
        };
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .envs(spec.env.iter().cloned())
            .envs(self.credentials_env(id))
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return RunOutcome::Failed(format!("could not start '{}': {e}", spec.program));
            }
        };
        self.record_run(id, child.id());
        let stderr = child.stderr.take().expect("piped stderr");
        let stderr_tail = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut tail = VecDeque::new();
            while let Ok(Some(l)) = lines.next_line().await {
                if tail.len() == STDERR_TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(l);
            }
            Vec::from(tail).join("\n")
        });
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        // The protocol has no place for instructions of our own.
        let text = match &req.system_prompt {
            Some(rules) => format!("{rules}\n\n{}", req.prompt),
            None => req.prompt.clone(),
        };
        let prompt = orch_agents::acp::Prompt {
            cwd: &req.cwd,
            text: &text,
            resume: req.resume_session.as_deref(),
            model: req.model.as_deref(),
            auto_approve: adapter.spec().auto_approve,
        };
        let emit = |kind: AgentEventKind| {
            if let AgentEventKind::SessionStarted { session_id, .. } = &kind {
                let _ = self.set_session(id, session_id.clone());
            }
            if let Err(e) = self.emit(id, kind) {
                tracing::error!(task = %id, "storing event failed: {e:#}");
            }
        };
        let turn = tokio::select! {
            _ = &mut cancel => {
                // Killing the process ends the turn; the agent keeps the session for later.
                let _ = child.kill().await;
                return RunOutcome::Cancelled;
            }
            t = orch_agents::acp::run(stdout, stdin, prompt, emit) => t,
        };
        // One prompt per process: the session lives on in the agent's own storage.
        let _ = child.kill().await;
        let _ = child.wait().await;
        match turn {
            Ok(t) => {
                let tokens = match (t.input_tokens, t.output_tokens) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
                };
                let _ = self.emit(
                    id,
                    AgentEventKind::Result {
                        success: t.success,
                        text: t.text.clone(),
                        cost_usd: None,
                        input_tokens: t.input_tokens,
                        output_tokens: t.output_tokens,
                    },
                );
                if t.success {
                    RunOutcome::Succeeded {
                        text: t.text,
                        cost: None,
                        tokens,
                    }
                } else {
                    RunOutcome::Failed(format!("the agent stopped: {}", t.stop_reason))
                }
            }
            Err(e) => {
                let tail = stderr_tail.await.unwrap_or_default();
                RunOutcome::Failed(if tail.is_empty() {
                    e
                } else {
                    format!("{e}: {tail}")
                })
            }
        }
    }

    /// Spawn the CLI, stream its events. Returns how the run ended.
    async fn run_headless(
        &self,
        id: TaskId,
        adapter: &dyn AgentAdapter,
        req: &RunRequest,
        mut cancel: oneshot::Receiver<()>,
    ) -> RunOutcome {
        let spec = adapter.headless_command(req);
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .envs(spec.env.iter().cloned())
            .envs(self.credentials_env(id))
            // A worker must not think it runs nested inside another Claude Code session.
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return RunOutcome::Failed(format!("could not start '{}': {e}", spec.program));
            }
        };
        self.record_run(id, child.id());

        let stderr = child.stderr.take().expect("piped stderr");
        let stderr_tail = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut tail = VecDeque::new();
            while let Ok(Some(l)) = lines.next_line().await {
                if tail.len() == STDERR_TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(l);
            }
            Vec::from(tail).join("\n")
        });

        let mut parser = adapter.new_parser();
        let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        let mut result: Option<FinalResult> = None;
        loop {
            tokio::select! {
                _ = &mut cancel => {
                    let _ = child.kill().await;
                    return RunOutcome::Cancelled;
                }
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        for kind in parser.parse_line(&line) {
                            match &kind {
                                AgentEventKind::SessionStarted { session_id, .. } => {
                                    let _ = self.set_session(id, session_id.clone());
                                }
                                AgentEventKind::Result { success, text, cost_usd, input_tokens, output_tokens } => {
                                    let tokens = match (input_tokens, output_tokens) {
                                        (None, None) => None,
                                        (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
                                    };
                                    result = Some((*success, text.clone(), *cost_usd, tokens));
                                }
                                _ => {}
                            }
                            if let Err(e) = self.emit(id, kind) {
                                tracing::error!(task = %id, "storing event failed: {e:#}");
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = child.kill().await;
                        return RunOutcome::Failed(format!("reading agent output failed: {e}"));
                    }
                },
            }
        }
        let status = tokio::select! {
            _ = &mut cancel => {
                let _ = child.kill().await;
                return RunOutcome::Cancelled;
            }
            s = child.wait() => s,
        };
        let tail = stderr_tail.await.unwrap_or_default();
        match (result, status) {
            (Some((true, text, cost, tokens)), _) => RunOutcome::Succeeded { text, cost, tokens },
            (Some((false, text, _, _)), _) => {
                RunOutcome::Failed(text.filter(|t| !t.is_empty()).unwrap_or(tail))
            }
            (None, Ok(s)) => RunOutcome::Failed(format!(
                "agent exited ({s}) without a result{}",
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(": {tail}")
                }
            )),
            (None, Err(e)) => RunOutcome::Failed(format!("waiting for agent failed: {e}")),
        }
    }

    fn finish(self: &Arc<Self>, id: TaskId, outcome: RunOutcome) -> Result<()> {
        let mut task = self.task(id)?;
        match outcome {
            RunOutcome::Cancelled => {
                // cancel_task already moved the task; nothing else to do.
                return Ok(());
            }
            RunOutcome::Succeeded { text, cost, tokens } => {
                let text = text.map(|t| self.masked(&task, t));
                let said = text.clone();
                let leaks = self.files_with_credentials(&task);
                let text = if leaks.is_empty() {
                    text
                } else {
                    Some(format!(
                        "{}\n\n{}",
                        leak_warning(&leaks),
                        text.unwrap_or_default()
                    ))
                };
                // Commit whatever the agent changed so review and merge see a clean branch.
                if let Some(wt) = task.worktree.as_ref().filter(|_| leaks.is_empty()) {
                    let repo = Repo::open(wt)?;
                    let msg = commit_subject(&task);
                    if let Err(e) = repo.commit_all(wt, &msg) {
                        tracing::warn!(task = %id, "auto-commit failed: {e}");
                    }
                }
                // Before the task is in review, so no merge removes the worktree first.
                // After the commit: what it holds needs no copy.
                if let (Some(wt), Some(into), Some(said)) =
                    (&task.worktree, self.kept_dir(id), &said)
                    && let Err(e) = kept::keep(wt, &into, said)
                {
                    tracing::warn!(task = %id, "keeping pictures failed: {e:#}");
                }
                let cost = sum_cost(task.cost_usd, cost);
                let tokens = sum_tokens(task.tokens, tokens);
                self.transition(
                    &mut task,
                    TaskAction::Complete {
                        result: text,
                        cost_usd: cost,
                        tokens,
                    },
                )?;
            }
            RunOutcome::Failed(error) => {
                let error = self.masked(&task, error);
                self.emit(
                    id,
                    AgentEventKind::Error {
                        message: error.clone(),
                    },
                )?;
                self.transition(&mut task, TaskAction::Fail { error })?;
            }
        }
        self.start_ready(task.project_id)?;
        Ok(())
    }

    /// Stop a running task (kills the process) or cancel a backlog/review task.
    pub fn cancel_task(&self, id: TaskId) -> Result<Task> {
        let mut task = self.task(id)?;
        self.transition(&mut task, TaskAction::Cancel)?;
        if let Some(mut r) = self.running.lock().expect("running lock").remove(&id)
            && let Some(tx) = r.cancel.take()
        {
            let _ = tx.send(());
        }
        Ok(task)
    }

    /// Move a Failed/Cancelled task back to Backlog and start it if ready.
    pub fn retry_task(self: &Arc<Self>, id: TaskId) -> Result<Task> {
        let mut task = self.task(id)?;
        self.transition(&mut task, TaskAction::Retry)?;
        self.start_ready(task.project_id)?;
        self.task(id)
    }

    /// The task's changes: its branch against the one it started from, or once merged, what
    /// the merge brought in.
    pub fn diff(&self, id: TaskId) -> Result<String> {
        let (repo, from, to) = self.diff_range(id)?;
        Ok(repo.diff(&from, &to)?)
    }

    /// The files [`Runtime::diff`] changes, with the lines added and removed in each.
    pub fn diff_stat(&self, id: TaskId) -> Result<Vec<DiffStat>> {
        let (repo, from, to) = self.diff_range(id)?;
        Ok(repo.diff_stat(&from, &to)?)
    }

    /// The repository of a task and the two ends of its changes.
    fn diff_range(&self, id: TaskId) -> Result<(Repo, String, String)> {
        let task = self.task(id)?;
        let project = self.project(task.project_id)?;
        let repo = Repo::open(&project.root)?;
        if let Some(commit) = task.merged_commit {
            let from = task.merged_from.unwrap_or_else(|| format!("{commit}^1"));
            return Ok((repo, from, commit));
        }
        if task.state == TaskState::Done {
            bail!("this task was merged before merge commits were recorded; its branch is gone");
        }
        let branch = task
            .branch
            .ok_or_else(|| anyhow!("task has no branch yet"))?;
        let base = match task.base.filter(|b| repo.branch_exists(b)) {
            Some(b) => b,
            None => repo.current_branch()?,
        };
        Ok((repo, base, branch))
    }

    pub fn branches(&self, project: ProjectId) -> Result<Branches> {
        Ok(Repo::open(&self.project(project)?.root)?.branches()?)
    }

    /// Check out another branch in the project folder: the orchestrator reads it, new tasks
    /// start from it and are merged into it. Existing tasks keep the branch they belong to.
    pub fn switch_branch(&self, project: ProjectId, to: &SwitchTo) -> Result<()> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let _tree = self.tree_lock.lock().expect("tree lock");
        repo.switch(to)?;
        Ok(())
    }

    /// Move the branch checked out in the project folder to a commit.
    pub fn reset_branch(
        &self,
        project: ProjectId,
        branch: &str,
        commit: &str,
        mode: ResetMode,
    ) -> Result<Option<ResetUndo>> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let _tree = self.tree_lock.lock().expect("tree lock");
        Ok(repo.reset(branch, commit, mode)?)
    }

    /// Rebase the branch checked out in the project folder onto a commit; see `Repo::rebase`.
    pub fn rebase_branch(
        &self,
        project: ProjectId,
        branch: &str,
        commit: &str,
    ) -> Result<ResetUndo> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let _tree = self.tree_lock.lock().expect("tree lock");
        Ok(repo.rebase(branch, commit)?)
    }

    /// The commits an interactive rebase onto `onto` can change; see `Repo::rebase_range`.
    pub fn rebase_range(&self, project: ProjectId, onto: &str) -> Result<RebaseRange> {
        Ok(Repo::open(&self.project(project)?.root)?.rebase_range(onto)?)
    }

    /// Run an interactive rebase in the project folder; see `Repo::rebase_steps`.
    pub fn rebase_steps(
        &self,
        project: ProjectId,
        range: &RebaseRange,
        new: &[NewCommit],
    ) -> Result<ResetUndo> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let _tree = self.tree_lock.lock().expect("tree lock");
        Ok(repo.rebase_steps(range, new)?)
    }

    /// The commits that rebase would replace.
    pub fn rewrite(&self, project: ProjectId, commit: &str) -> Result<Rewrite> {
        Ok(Repo::open(&self.project(project)?.root)?.rewrite(commit)?)
    }

    /// Bring the fetched commits of its remote branch into the branch checked out.
    pub fn merge_upstream(&self, project: ProjectId, branch: &str) -> Result<()> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let _tree = self.tree_lock.lock().expect("tree lock");
        repo.merge_upstream(branch)?;
        Ok(())
    }

    /// Tag a commit; see `Repo::create_tag`.
    pub fn create_tag(
        &self,
        project: ProjectId,
        name: &str,
        commit: &str,
        message: &str,
    ) -> Result<()> {
        let repo = Repo::open(&self.project(project)?.root)?;
        repo.create_tag(name, commit, message)?;
        Ok(())
    }

    /// What deleting a branch would lose; see `Repo::branch_loss`.
    pub fn branch_loss(
        &self,
        project: ProjectId,
        local: Option<&str>,
        remote: Option<&str>,
    ) -> Result<BranchLoss> {
        Ok(Repo::open(&self.project(project)?.root)?.branch_loss(local, remote)?)
    }

    /// Delete a branch here only, whether it is merged or not.
    pub fn delete_branch(&self, project: ProjectId, name: &str) -> Result<()> {
        Repo::open(&self.project(project)?.root)?.delete_branch(name, true)?;
        Ok(())
    }

    /// Delete a tag here only; see `Repo::delete_tag`.
    pub fn delete_tag(&self, project: ProjectId, name: &str) -> Result<()> {
        Repo::open(&self.project(project)?.root)?.delete_tag(name)?;
        Ok(())
    }

    /// Discard every uncommitted change in the project folder.
    pub fn discard_changes(&self, project: ProjectId) -> Result<Option<ResetUndo>> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let _tree = self.tree_lock.lock().expect("tree lock");
        Ok(repo.discard_all()?)
    }

    pub fn undo_reset(&self, project: ProjectId, undo: &ResetUndo) -> Result<()> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let _tree = self.tree_lock.lock().expect("tree lock");
        repo.undo_reset(undo)?;
        Ok(())
    }

    pub fn hard_reset_loss(&self, project: ProjectId, commit: &str) -> Result<ResetLoss> {
        let repo = Repo::open(&self.project(project)?.root)?;
        let mut files = repo.status(repo.root())?;
        files.retain(|f| f.index != '?');
        let conflict = |f: &orch_git::FileStatus| {
            f.index == 'U' || f.worktree == 'U' || (f.index == f.worktree && "AD".contains(f.index))
        };
        Ok(ResetLoss {
            commits: repo.commits_after(commit)?,
            undoable: !files.iter().any(conflict),
            files: files.into_iter().map(|f| f.path).collect(),
        })
    }

    /// Refuses when the project folder is on another branch than the task belongs to: a
    /// merge goes into the branch that is checked out.
    pub fn check_merge_branch(&self, task: &Task) -> Result<()> {
        let project = self.project(task.project_id)?;
        let repo = Repo::open(&project.root)?;
        let Some(base) = task.base.as_ref().filter(|b| repo.branch_exists(b)) else {
            return Ok(());
        };
        let current = repo.current_branch()?;
        if *base != current {
            let current = match current.as_str() {
                "HEAD" => "no branch".to_string(),
                b => format!("the branch \"{b}\""),
            };
            bail!(
                "can't merge #{} yet: it belongs to the branch \"{base}\", but {} is on \
                 {current}. The user has to switch back to \"{base}\" in the Graph first",
                task.number,
                project.name
            );
        }
        Ok(())
    }

    /// Uncommitted files in the project's main working tree (outside Halyard's own work dir).
    /// New tasks start from the last commit, so workers do not see these changes.
    pub fn uncommitted_files(&self, project_id: ProjectId) -> Result<Vec<String>> {
        let project = self.project(project_id)?;
        let repo = Repo::open(&project.root)?;
        let prefix = format!("{WORK_DIR}/");
        Ok(repo
            .uncommitted_files()?
            .into_iter()
            .filter(|f| !f.starts_with(&prefix))
            .collect())
    }

    /// Merge a task in Review into the branch it started from, which must be the one checked
    /// out (see [`Self::check_merge_branch`]), then remove its worktree
    /// and branch. On conflict, the task stays in Review and the conflict is returned.
    pub fn merge_task(self: &Arc<Self>, id: TaskId) -> Result<MergeOutcome> {
        let mut task = self.task(id)?;
        if task.state != TaskState::Review {
            bail!(
                "only tasks in review can be merged (task is {:?})",
                task.state
            );
        }
        let project = self.project(task.project_id)?;
        let repo = Repo::open(&project.root)?;
        let branch = task
            .branch
            .clone()
            .ok_or_else(|| anyhow!("task has no branch"))?;
        let leaks = self.files_with_credentials(&task);
        if !leaks.is_empty() {
            bail!("can't merge #{}: {}", task.number, leak_warning(&leaks));
        }
        if let Some(wt) = &task.worktree {
            repo.commit_all(wt, &commit_subject(&task))?;
        }
        let tree = self.tree_lock.lock().expect("tree lock");
        self.check_merge_branch(&task)?;
        let blocking = blocking_files(&repo.uncommitted_files()?, &repo.files_changed_by(&branch)?);
        if !blocking.is_empty() {
            bail!(
                "can't merge yet: {} has uncommitted changes to files this task also changes: {}. \
                 Commit or stash them there, then merge again",
                project.root.display(),
                list_some(&blocking, 8)
            );
        }
        let before = repo.head_commit()?;
        let outcome = repo.merge(
            &branch,
            &format!("Merge #{}: {}", task.number, task.title),
            self.fast_forward(self.settings_scope(&task)),
        )?;
        drop(tree);
        if matches!(outcome, MergeOutcome::Conflict { .. }) {
            return Ok(outcome);
        }
        self.transition(&mut task, TaskAction::Merge)?;
        if let MergeOutcome::Merged { commit } = &outcome {
            task.merged_commit = Some(commit.clone());
            task.merged_from = Some(before);
            task.updated_at = Utc::now();
            self.save(&task)?;
        }
        if let Some(wt) = task.worktree.take() {
            if let Err(e) = repo.remove_worktree(&wt, true) {
                tracing::warn!(task = %id, "removing worktree failed: {e}");
            }
            if let Err(e) = repo.delete_branch(&branch, true) {
                tracing::warn!(task = %id, "deleting branch failed: {e}");
            }
            task.updated_at = Utc::now();
            self.save(&task)?;
        }
        if let Err(e) = self.start_waiting_elsewhere(&task) {
            tracing::warn!(task = %id, "starting tasks that waited for the merge failed: {e:#}");
        }
        Ok(outcome)
    }

    /// Tasks in Backlog of projects other than `but` that depend on one of the tasks `on`.
    fn waiting_elsewhere(&self, but: &[ProjectId], on: &[TaskId]) -> Result<Vec<Task>> {
        let mut waiting = Vec::new();
        for p in self.store.list_projects()? {
            if !but.contains(&p.id) {
                waiting.extend(self.store.list_tasks(p.id)?.into_iter().filter(|t| {
                    t.state == TaskState::Backlog && t.depends_on.iter().any(|d| on.contains(d))
                }));
            }
        }
        Ok(waiting)
    }

    /// A merge is what tasks in a workspace's other repositories wait for: start them.
    fn start_waiting_elsewhere(self: &Arc<Self>, merged: &Task) -> Result<()> {
        let projects: BTreeSet<ProjectId> = self
            .waiting_elsewhere(&[merged.project_id], &[merged.id])?
            .into_iter()
            .map(|t| t.project_id)
            .collect();
        for p in projects {
            self.start_ready(p)?;
        }
        Ok(())
    }

    /// Wait until every task is settled (Review/Done/Failed/Cancelled) or the timeout passes.
    /// Returns the tasks' current state either way.
    pub async fn wait_for(&self, ids: &[TaskId], timeout: Duration) -> Result<Vec<Task>> {
        let mut rx = self.bus.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let tasks = ids
                .iter()
                .map(|id| self.task(*id))
                .collect::<Result<Vec<_>>>()?;
            if tasks.iter().all(|t| t.state.is_settled()) {
                return Ok(tasks);
            }
            // Wake on any task change (or lag), then re-read from the store.
            loop {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Err(_) => return ids.iter().map(|id| self.task(*id)).collect(),
                    Ok(Ok(BusEvent::TaskChanged(t))) if ids.contains(&t.id) => break,
                    Ok(Ok(_)) => continue,
                    Ok(Err(_)) => break, // lagged or closed: re-check
                }
            }
        }
    }

    /// Events of a task after `after_seq`.
    pub fn events(&self, id: TaskId, after_seq: Option<u64>) -> Result<Vec<AgentEvent>> {
        Ok(self.store.list_events(id, after_seq)?)
    }

    /// The project's task branches that still exist and were never merged:
    /// (task title, branch). Removing the project with git cleanup deletes their work.
    pub fn unmerged_branches(&self, project: ProjectId) -> Result<Vec<(String, String)>> {
        let p = self.project(project)?;
        let Ok(repo) = Repo::open(&p.root) else {
            return Ok(Vec::new());
        };
        Ok(self
            .store
            .list_tasks(project)?
            .into_iter()
            .filter(|t| t.merged_commit.is_none())
            .filter_map(|t| Some((t.title, t.branch?)))
            .filter(|(_, b)| repo.branch_exists(b))
            .collect())
    }

    /// Remove a project from Halyard: its tasks and their threads. The folder and its git
    /// history stay; with `clean_git` the tasks' worktrees and branches are deleted too.
    /// Refused while one of its tasks runs or tasks elsewhere wait for them. Returns what
    /// could not be cleaned up.
    pub fn remove_project(&self, project: ProjectId, clean_git: bool) -> Result<Vec<String>> {
        let p = self.project(project)?;
        self.remove(&[p], &[], None, clean_git)
    }

    /// The repositories of `w` as removing it treats them: those that are removed with it,
    /// and those that stay because another project has them too (old data only).
    pub fn removal_of(&self, w: &Workspace) -> (Vec<ProjectId>, Vec<ProjectId>) {
        let others: Vec<Workspace> = self
            .workspaces()
            .into_iter()
            .filter(|o| o.id != w.id)
            .collect();
        w.projects
            .iter()
            .copied()
            .partition(|p| !others.iter().any(|o| o.projects.contains(p)))
    }

    /// Remove a project with several repositories from Halyard, with all of them and as
    /// [`Runtime::remove_project`] does for one; tasks of one may depend on those of
    /// another. A repository that another project has too only leaves this one. Refused
    /// for all of them or none.
    pub fn remove_with_repositories(
        &self,
        id: WorkspaceId,
        clean_git: bool,
    ) -> Result<Vec<String>> {
        let w = self
            .workspace(id)
            .ok_or_else(|| anyhow!("this project was removed from Halyard"))?;
        let (gone, stay) = self.removal_of(&w);
        let read = |ids: &[ProjectId]| -> Result<Vec<Project>> {
            ids.iter().map(|p| self.project(*p)).collect()
        };
        self.remove(&read(&gone)?, &read(&stay)?, Some(id), clean_git)
    }

    /// Delete the projects `gone` and the workspace `whole` they were removed with, in one
    /// write. `stay` are the other repositories of `whole`: nothing of theirs is deleted,
    /// but no task of theirs may be running either.
    fn remove(
        &self,
        gone: &[Project],
        stay: &[Project],
        whole: Option<WorkspaceId>,
        clean_git: bool,
    ) -> Result<Vec<String>> {
        let several = gone.len() + stay.len() > 1;
        let ids: Vec<ProjectId> = gone.iter().map(|p| p.id).collect();
        let mut tasks = Vec::new();
        let mut running = Vec::new();
        for p in gone.iter().chain(stay) {
            let list = self.store.list_tasks(p.id)?;
            running.extend(
                list.iter()
                    .filter(|t| t.state == TaskState::Running || self.is_running(t.id))
                    .map(|t| t.title.clone()),
            );
            if ids.contains(&p.id) {
                tasks.push((p, list));
            }
        }
        if !running.is_empty() {
            bail!(
                "these tasks are still running; cancel them first: {}",
                list_some(&running, 8)
            );
        }
        let task_ids: Vec<TaskId> = tasks
            .iter()
            .flat_map(|(_, list)| list.iter().map(|t| t.id))
            .collect();
        let waiting: Vec<String> = self
            .waiting_elsewhere(&ids, &task_ids)?
            .into_iter()
            .map(|t| t.title)
            .collect();
        if !waiting.is_empty() {
            bail!(
                "tasks in other projects wait for this project's tasks; cancel them first: {}",
                list_some(&waiting, 8)
            );
        }
        // Other workspaces go on with their other projects; one left empty goes too.
        let (mut dropped, mut shrunk) = (Vec::new(), Vec::new());
        for mut w in self.workspaces() {
            let before = w.projects.len();
            w.projects.retain(|p| !ids.contains(p));
            if whole == Some(w.id) || (w.projects.is_empty() && before > 0) {
                dropped.push(w.id);
            } else if w.projects.len() < before {
                shrunk.push(w);
            }
        }
        let scopes: Vec<Scope> = ids
            .iter()
            .map(|p| Scope::from(*p))
            .chain(dropped.iter().map(|w| Scope::from(*w)))
            .collect();
        let settings: projects::SettingsWrites = scopes
            .iter()
            .flat_map(|s| projects::removed_settings(*s))
            .collect();
        self.store.apply(&Change {
            deleted: &dropped,
            deleted_projects: &ids,
            settings: &settings,
            ..Change::default()
        })?;
        // Only now that nothing can refuse or fail any more: git, and what is kept beside
        // the database.
        let mut problems = Vec::new();
        if clean_git {
            for (p, list) in &tasks {
                let found = clean_up_git(&p.root, list);
                if several {
                    let name = folder_name(&p.root);
                    problems.extend(found.into_iter().map(|e| format!("{name}: {e}")));
                } else {
                    problems.extend(found);
                }
            }
        }
        for id in task_ids {
            self.remove_kept(id);
        }
        for scope in scopes {
            self.drop_values(scope, None);
        }
        self.credentials_changed();
        for id in ids {
            self.bus.publish(BusEvent::ProjectRemoved(id));
        }
        for w in shrunk {
            self.bus.publish(BusEvent::WorkspaceChanged(w));
        }
        for id in dropped {
            self.bus.publish(BusEvent::WorkspaceRemoved(id));
        }
        Ok(problems)
    }

    pub fn is_running(&self, id: TaskId) -> bool {
        self.running.lock().expect("running lock").contains_key(&id)
    }

    // ----- internals -----

    fn transition(&self, task: &mut Task, action: TaskAction) -> Result<()> {
        self.transition_then(task, action, |_| ())
    }

    /// [`Runtime::transition`], with `then` run before any other state change can happen.
    fn transition_then(
        &self,
        task: &mut Task,
        action: TaskAction,
        then: impl FnOnce(TaskId),
    ) -> Result<()> {
        let _g = self.state_lock.lock().expect("state lock");
        // Re-read so concurrent changes (e.g. a cancel racing a finish) are not lost.
        let mut current = self.task(task.id)?;
        task_engine::apply(&mut current, action, Utc::now())?;
        // Keep fields the caller set (branch/base/worktree) that are not part of the transition.
        current.branch = task.branch.clone().or(current.branch);
        current.base = task.base.clone().or(current.base);
        current.worktree = task.worktree.clone().or(current.worktree);
        self.store.update_task(&current)?;
        then(current.id);
        self.bus.publish(BusEvent::TaskChanged(current.clone()));
        *task = current;
        Ok(())
    }

    /// For a start that was called off after its worktree was made (the task was cancelled
    /// meanwhile): the task keeps it, and a retry goes on in it. Without this the retry would
    /// fail on the branch that already exists.
    fn keep_worktree(&self, task: &Task) {
        let _g = self.state_lock.lock().expect("state lock");
        let Ok(mut current) = self.task(task.id) else {
            return;
        };
        current.branch = task.branch.clone().or(current.branch);
        current.base = task.base.clone().or(current.base);
        current.worktree = task.worktree.clone().or(current.worktree);
        match self.store.update_task(&current) {
            Ok(()) => self.bus.publish(BusEvent::TaskChanged(current)),
            Err(e) => tracing::warn!(task = %task.id, "recording the worktree failed: {e}"),
        }
    }

    fn save(&self, task: &Task) -> Result<()> {
        let _g = self.state_lock.lock().expect("state lock");
        self.store.update_task(task)?;
        self.bus.publish(BusEvent::TaskChanged(task.clone()));
        Ok(())
    }

    fn set_session(&self, id: TaskId, session_id: String) -> Result<()> {
        let _g = self.state_lock.lock().expect("state lock");
        let mut task = self.task(id)?;
        if task.session_id.as_deref() != Some(session_id.as_str()) {
            task.session_id = Some(session_id);
            self.store.update_task(&task)?;
            self.bus.publish(BusEvent::TaskChanged(task));
        }
        Ok(())
    }

    /// `text` without the values of the task's credentials.
    fn masked(&self, task: &Task, text: String) -> String {
        match self.masker(task) {
            Some(m) => m.mask(&text),
            None => text,
        }
    }

    fn emit(&self, task_id: TaskId, kind: AgentEventKind) -> Result<()> {
        // Agents should never have a value; if one shows up anyway, it is not saved here.
        let task = self.credentials.any().then(|| self.task(task_id).ok());
        let masker = task.flatten().and_then(|t| self.masker(&t));
        let kind = match masker {
            Some(m) => m.mask_json(kind),
            None => kind,
        };
        let _g = self.state_lock.lock().expect("state lock");
        let seq = self.store.last_seq(task_id)?.map_or(0, |s| s + 1);
        let event = AgentEvent {
            task_id,
            seq,
            at: Utc::now(),
            kind,
        };
        self.store.append_event(&event)?;
        self.bus.publish(BusEvent::Agent(event));
        Ok(())
    }
}

/// "bug" or "task".
pub fn note_kind(task: &Task) -> &'static str {
    match task.note.as_ref().map(|n| n.kind) {
        Some(NoteKind::Bug) => "bug",
        _ => "task",
    }
}

fn checked_note(note: Note) -> Result<Note> {
    // One line: it is a title, and it is typed into the orchestrator's terminal.
    let title = note.title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        bail!("Give it a title.");
    }
    Ok(Note {
        title,
        text: note.text.trim().to_string(),
        ..note
    })
}

enum RunOutcome {
    Succeeded {
        text: Option<String>,
        cost: Option<f64>,
        tokens: Option<u64>,
    },
    Failed(String),
    Cancelled,
}

/// A task commit's subject: "#12 Title [halyard task 1a2b3c4d]". The marker at the end
/// links the commit back to its task (`AppModel::task_of_commit`).
fn commit_subject(task: &Task) -> String {
    format!(
        "#{} {} [halyard task {}]",
        task.number,
        task.title,
        task.id.short()
    )
}

fn sum_cost(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

/// (success, text, cost, tokens) from the final result event.
type FinalResult = (bool, Option<String>, Option<f64>, Option<u64>);

fn sum_tokens(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
    }
}

/// The per-user data directory of the app (`<data dir>`).
fn data_base_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            if cfg!(target_os = "macos") {
                home.join("Library/Application Support")
            } else {
                home.join(".local/share")
            }
        })
}

/// Default location of the app database: `<data dir>/halyard/halyard.db`.
pub fn default_db_path() -> PathBuf {
    data_base_dir().join("halyard").join("halyard.db")
}

/// One-time migration from the app's old name: copies the database (and its WAL files) from
/// `<data dir>/orchestrator/orchestrator.db` to the new location. Never moves or deletes.
/// Returns true if anything was copied.
pub fn migrate_legacy_data() -> std::io::Result<bool> {
    migrate_legacy_data_in(&data_base_dir())
}

fn migrate_legacy_data_in(data_dir: &Path) -> std::io::Result<bool> {
    let old = data_dir.join("orchestrator");
    let new = data_dir.join("halyard");
    if new.join("halyard.db").exists() || !old.join("orchestrator.db").exists() {
        return Ok(false);
    }
    std::fs::create_dir_all(&new)?;
    for suffix in ["", "-wal", "-shm"] {
        let from = old.join(format!("orchestrator.db{suffix}"));
        if from.exists() {
            std::fs::copy(&from, new.join(format!("halyard.db{suffix}")))?;
        }
    }
    Ok(true)
}

/// The uncommitted files a merge would touch.
fn blocking_files(uncommitted: &[String], changed: &[String]) -> Vec<String> {
    uncommitted
        .iter()
        .filter(|f| changed.contains(f))
        .cloned()
        .collect()
}

/// What a hard reset takes away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetLoss {
    /// How many commits the branch loses.
    pub commits: usize,
    /// Files with uncommitted changes. New files git does not know yet are not among them.
    pub files: Vec<String>,
    /// Not with merge conflicts: git can't put those aside.
    pub undoable: bool,
}

/// Delete the worktrees and branches of a removed repository's tasks; returns what could
/// not be deleted.
fn clean_up_git(root: &Path, tasks: &[Task]) -> Vec<String> {
    let repo = match Repo::open(root) {
        Ok(repo) => repo,
        Err(e) => {
            return vec![format!(
                "{} is no longer a git repository ({e}); nothing was cleaned up there",
                root.display()
            )];
        }
    };
    let mut problems = Vec::new();
    for t in tasks {
        if let Some(wt) = t.worktree.as_ref().filter(|w| w.exists())
            && let Err(e) = repo.remove_worktree(wt, true)
        {
            problems.push(format!("worktree {}: {e}", wt.display()));
        }
        if let Some(b) = t.branch.as_ref().filter(|b| repo.branch_exists(b))
            && let Err(e) = repo.delete_branch(b, true)
        {
            problems.push(format!("branch {b}: {e}"));
        }
    }
    problems
}

/// "a, b, c and N more"
pub fn list_some(items: &[String], max: usize) -> String {
    let shown = items
        .iter()
        .take(max)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > max {
        format!("{shown} and {} more", items.len() - max)
    } else {
        shown
    }
}

#[cfg(test)]
mod migrate_tests {
    use super::*;

    #[test]
    fn copies_legacy_db_only_when_new_is_missing() {
        let root =
            std::env::temp_dir().join(format!("halyard-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let root = root.as_path();
        assert!(!migrate_legacy_data_in(root).unwrap());

        let old = root.join("orchestrator");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("orchestrator.db"), "db").unwrap();
        std::fs::write(old.join("orchestrator.db-wal"), "wal").unwrap();
        assert!(migrate_legacy_data_in(root).unwrap());
        let new = root.join("halyard");
        assert_eq!(
            std::fs::read_to_string(new.join("halyard.db")).unwrap(),
            "db"
        );
        assert_eq!(
            std::fs::read_to_string(new.join("halyard.db-wal")).unwrap(),
            "wal"
        );
        assert!(!new.join("halyard.db-shm").exists());
        assert!(old.join("orchestrator.db").exists());
        assert!(old.join("orchestrator.db-wal").exists());

        // The new db now exists: nothing more to do.
        assert!(!migrate_legacy_data_in(root).unwrap());
        std::fs::remove_dir_all(root).ok();
    }
}
