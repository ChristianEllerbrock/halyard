//! The MCP tools the orchestrator AI uses to plan, delegate and monitor work.
//!
//! Every tool returns `Result<String, String>`: Ok is JSON or text for the model, Err becomes an
//! MCP tool error (is_error = true) with a message the model can act on.

use crate::activity::CallActivity;
use crate::status::{self, SharedClock, UPDATE_INTERVAL, shared_clock};
use orch_core::bus::BusEvent;
use orch_core::model::{
    AgentEventKind, AgentMode, Difficulty, Note, Project, Scope, Task, TaskId, TaskState,
};
use orch_runtime::{NewTask, Runtime};
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolRequestParams, CallToolResponse};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Decides whether the orchestrator may merge a task. The UI implements this with a dialog.
pub trait MergeApprover: Send + Sync {
    /// Resolve to true to allow the merge.
    fn approve(&self, task: &Task) -> futures_shim::BoxFuture<bool>;
}

pub mod futures_shim {
    pub type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;
}

/// Approves every merge (tests, or when the user opted in to auto-merge).
pub struct AutoApprove;
impl MergeApprover for AutoApprove {
    fn approve(&self, _task: &Task) -> futures_shim::BoxFuture<bool> {
        Box::pin(async { true })
    }
}

/// Refuses every merge: the user merges from the UI.
pub struct NeverApprove;
impl MergeApprover for NeverApprove {
    fn approve(&self, _task: &Task) -> futures_shim::BoxFuture<bool> {
        Box::pin(async { false })
    }
}

/// Per-session tool handler. Cheap to clone; created per MCP session.
#[derive(Clone)]
pub struct OrchestratorTools {
    pub(crate) rt: Arc<Runtime>,
    /// What this orchestrator works on: a project with one repository, or with several.
    pub(crate) scope: Scope,
    pub(crate) approver: Arc<dyn MergeApprover>,
    /// Merges waiting for the user or running, shared by all sessions of a server.
    pub(crate) merges: PendingMerges,
    /// Longest a single call may block (see [`MAX_CALL_SECS`]).
    pub(crate) call_limit: Duration,
    /// When the next status update is due, shared by all sessions of a server.
    pub(crate) clock: SharedClock,
    /// The tool calls in progress, shared by all sessions of a server.
    pub(crate) calls: Arc<CallActivity>,
}

/// The outcome of a merge request once the user answered and git ran; `None` while waiting.
type MergeOutcomeRx = watch::Receiver<Option<Result<String, String>>>;
pub(crate) type PendingMerges = Arc<Mutex<HashMap<TaskId, MergeOutcomeRx>>>;

/// MCP clients give up on a request after a while (Claude Code: 60 s), so no tool call may
/// block longer than this. Long waits are split into repeated calls.
pub const MAX_CALL_SECS: u64 = 45;

impl OrchestratorTools {
    pub fn new(
        rt: Arc<Runtime>,
        scope: impl Into<Scope>,
        approver: Arc<dyn MergeApprover>,
    ) -> Self {
        Self {
            rt,
            scope: scope.into(),
            approver,
            merges: PendingMerges::default(),
            call_limit: Duration::from_secs(MAX_CALL_SECS),
            clock: shared_clock(UPDATE_INTERVAL),
            calls: Arc::default(),
        }
    }

    pub(crate) fn with_call_limit(mut self, limit: Duration) -> Self {
        self.call_limit = limit;
        self
    }

    /// Share pending merges with the other sessions of the same server.
    pub(crate) fn with_merges(mut self, merges: PendingMerges) -> Self {
        self.merges = merges;
        self
    }

    /// Share the status update clock with the other sessions of the same server.
    pub(crate) fn with_clock(mut self, clock: SharedClock) -> Self {
        self.clock = clock;
        self
    }

    /// Share the record of tool calls with the other sessions of the same server.
    pub(crate) fn with_calls(mut self, calls: Arc<CallActivity>) -> Self {
        self.calls = calls;
        self
    }

    /// Tell the app that the orchestrator read a task that waits for its review.
    fn looked_at(&self, task: &Task) {
        if task.state == TaskState::Review {
            self.rt.bus().publish(BusEvent::TaskLookedAt(task.id));
        }
        self.seen(task);
    }

    /// Tell the app that the orchestrator knows how a task ended.
    fn seen(&self, task: &Task) {
        if matches!(task.state, TaskState::Review | TaskState::Failed) {
            self.rt.bus().publish(BusEvent::TaskSeen(task.id));
        }
    }

    /// A task as `get_task` and `wait_for_tasks` return it: one in review says whether it
    /// merges without asking the user.
    fn detail(&self, t: &Task) -> TaskView {
        let mut view = self.view(t);
        view.auto_merge = (t.state == TaskState::Review).then(|| self.rt.merges_unasked(t));
        view
    }

    /// A working task as a status update names it.
    fn running_view(&self, t: &Task) -> RunningView {
        let now = chrono::Utc::now();
        let seconds_since = |at: chrono::DateTime<chrono::Utc>| {
            u64::try_from((now - at).num_seconds()).unwrap_or(0)
        };
        // A running task was last changed when it started (or resumed).
        let running_seconds = seconds_since(t.updated_at);
        let last = self.rt.store().last_event_at(t.id).ok().flatten();
        RunningView {
            id: t.id.to_string(),
            number: t.number,
            repo: self.view(t).repo,
            title: t.title.clone(),
            running_seconds,
            idle_seconds: last.map_or(running_seconds, |at| seconds_since(at).min(running_seconds)),
        }
    }

    /// For the given tasks: the outcomes of merges the user answered (each reported once, then
    /// forgotten) and the ids still waiting for the user's approval.
    pub(crate) fn take_merge_outcomes(
        &self,
        ids: &[TaskId],
    ) -> (Vec<serde_json::Value>, Vec<String>) {
        let mut merges = self.merges.lock().expect("merges lock");
        let mut done = Vec::new();
        let mut waiting = Vec::new();
        for id in ids {
            let Some(rx) = merges.get(id) else { continue };
            let outcome = rx.borrow().clone();
            match outcome {
                None => waiting.push(id.to_string()),
                Some(outcome) => {
                    merges.remove(id);
                    let (ok, text) = match outcome {
                        Ok(t) => (true, t),
                        Err(t) => (false, t),
                    };
                    done.push(serde_json::json!({
                        "id": id.to_string(), "merged": ok, "outcome": text,
                    }));
                }
            }
        }
        (done, waiting)
    }

    /// The repositories this orchestrator works on, read fresh (the user can change them).
    fn projects(&self) -> Vec<Project> {
        self.rt.projects_in(self.scope)
    }

    /// The project a new task goes to: the named repository, or the only one.
    fn repo(&self, name: Option<&str>) -> Result<Project, String> {
        let mut projects = self.projects();
        let known = || {
            let names: Vec<String> = self
                .projects()
                .iter()
                .map(|p| format!("{} ({})", p.name, p.root.display()))
                .collect();
            names.join(", ")
        };
        let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
            return match projects.len() {
                1 => Ok(projects.remove(0)),
                0 => Err("this project was removed from Halyard".to_string()),
                _ => Err(format!(
                    "say which repository the task is for (`repo`): {}",
                    known()
                )),
            };
        };
        let matches = |p: &Project| p.name.eq_ignore_ascii_case(name) || p.root.as_os_str() == name;
        if projects.iter().any(matches) {
            projects.retain(matches);
        } else {
            // The user can rename a project of one repository; its folder keeps its name.
            projects.retain(|p| orch_runtime::folder_name(&p.root).eq_ignore_ascii_case(name));
        }
        match projects.len() {
            1 => Ok(projects.remove(0)),
            0 => Err(format!(
                "no repository \"{name}\" here. Use one of: {}",
                known()
            )),
            _ => Err(format!(
                "several repositories are named \"{name}\"; give the folder instead: {}",
                known()
            )),
        }
    }

    /// The task as the model sees it; in a project of several repositories with its
    /// repository's name.
    fn view(&self, t: &Task) -> TaskView {
        let mut view = TaskView::from(t);
        if matches!(self.scope, Scope::Workspace(_)) {
            view.repo = self
                .projects()
                .into_iter()
                .find(|p| p.id == t.project_id)
                .map(|p| p.name);
        }
        view
    }

    /// Parse an id and check the task belongs to this server's project.
    pub(crate) fn own_task(&self, id: &str) -> Result<Task, String> {
        let id: TaskId = id
            .trim()
            .parse()
            .map_err(|_| format!("'{id}' is not a task id"))?;
        let task = self.rt.task(id).map_err(err)?;
        if !self.projects().iter().any(|p| p.id == task.project_id) {
            return Err(format!("task {id} belongs to another project"));
        }
        Ok(task)
    }
}

pub(crate) fn err(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

pub(crate) fn to_json<T: Serialize>(v: &T) -> Result<String, String> {
    serde_json::to_string_pretty(v).map_err(err)
}

/// What the model sees for a task: compact, no internal paths it doesn't need.
#[derive(Serialize)]
pub(crate) struct TaskView {
    id: String,
    /// The task's number in the project, as the user sees it ("#12").
    number: u32,
    /// The repository's name, in a project with several (numbers are counted per repository).
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    title: String,
    agent: String,
    state: String,
    depends_on: Vec<String>,
    branch: Option<String>,
    /// The project branch the task starts from and is merged into.
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    result: Option<String>,
    error: Option<String>,
    cost_usd: Option<f64>,
    tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    difficulty: Option<Difficulty>,
    /// What the user wrote, for a note (state "note") and in get_task for a task made from one.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<Note>,
    /// For a task in review, from get_task and wait_for_tasks: whether the user lets it merge
    /// without being asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_merge: Option<bool>,
    /// In Backlog and held back: it starts only with start_task.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    held: bool,
}

impl From<&Task> for TaskView {
    fn from(t: &Task) -> Self {
        Self {
            id: t.id.to_string(),
            number: t.number,
            repo: None,
            title: t.title.clone(),
            agent: t.agent.clone(),
            model: t.model.clone(),
            difficulty: t.difficulty,
            note: t.note.clone().filter(|_| t.state == TaskState::Note),
            state: serde_json::to_value(t.state)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default(),
            depends_on: t.depends_on.iter().map(|d| d.to_string()).collect(),
            branch: t.branch.clone(),
            base: t.base.clone(),
            result: t.result.clone(),
            error: t.error.clone(),
            cost_usd: t.cost_usd,
            tokens: t.tokens,
            auto_merge: None,
            held: t.held,
        }
    }
}

/// One entry of a status update's `running`.
#[derive(Serialize)]
struct RunningView {
    id: String,
    number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    title: String,
    /// Since the task started, or resumed with a follow-up.
    running_seconds: u64,
    /// Since its agent was last heard from.
    idle_seconds: u64,
}

// ----- parameters -----

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateTaskParams {
    /// Short title shown on the task board. Halyard numbers tasks itself (#1, #2, …): no
    /// "A:", "1." or similar prefix.
    pub title: String,
    /// Complete, self-contained instructions for the worker agent. It cannot see this
    /// conversation; include goals, constraints, relevant files and the definition of done.
    pub description: String,
    /// Agent name from list_agents: one with `allowed: true`. Use the `preferred` agent unless
    /// the user named another.
    pub agent: String,
    /// The repository the task works in, by name. Needed in a project with several
    /// repositories; a task changes only this one.
    #[serde(default)]
    pub repo: Option<String>,
    /// Ids of tasks that must reach review/done before this one starts. One in another
    /// repository of the project must be merged first.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Start right away when dependencies allow (default true). false holds the task back:
    /// nothing starts it until you call start_task for it (or the user starts it).
    #[serde(default)]
    pub start: Option<bool>,
    /// Model to run the task on, one of the agent's `models` from list_agents. Only when the
    /// user asked for a model; leave out to use the model the user set for the task's
    /// difficulty.
    #[serde(default)]
    pub model: Option<String>,
    /// "easy" (mechanical, small, fully specified), "medium" (the normal case: a clear feature
    /// or fix that follows what the project has) or "hard" (the worker has to find the
    /// solution: open design, a bug of unknown cause, architecture). Always give it: it picks
    /// the model.
    #[serde(default)]
    pub difficulty: Option<String>,
    /// Required for "hard": in one sentence, what the worker has to find out or decide that
    /// the brief cannot say. Added to the brief.
    #[serde(default)]
    pub hard_reason: Option<String>,
    /// Id of the user's note this task carries out: the note becomes the task and keeps its
    /// number. When a note needs several tasks, give it to the first one only.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitParams {
    /// Task ids to wait for.
    pub ids: Vec<String>,
    /// Seconds to wait at most in this call (default and max 45). Call again to keep waiting.
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TaskIdParams {
    /// Task id.
    pub id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReadOutputParams {
    /// Task id.
    pub id: String,
    /// Only events after this sequence number (from a previous call's `next_seq - 1`).
    #[serde(default)]
    pub after_seq: Option<u64>,
    /// Max characters of transcript to return (default 8000).
    #[serde(default)]
    pub max_chars: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SendMessageParams {
    /// Task id (must be in review).
    pub id: String,
    /// Follow-up instructions for the same agent session.
    pub text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SaveHandoffParams {
    /// The note for the next session, in Markdown: what was done, what is open or half
    /// done, decisions and their reasons, what to do next.
    pub note: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DiffParams {
    /// Task id.
    pub id: String,
    /// Max characters of diff to return (default 30000).
    #[serde(default)]
    pub max_chars: Option<usize>,
}

#[tool_router(vis = "pub(crate)")]
impl OrchestratorTools {
    #[tool(
        description = "List the worker agents with their strengths, the models each accepts \
        (for create_task's `model`), which ones the user allows for the tasks of this project \
        and which one is preferred."
    )]
    async fn list_agents(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct AgentView {
            name: String,
            kind: String,
            mode: AgentMode,
            description: String,
            /// Accepted values for create_task's `model`.
            models: String,
            /// The model used when create_task names none (the user's setting).
            #[serde(skip_serializing_if = "Option::is_none")]
            default_model: Option<String>,
            /// The models the user set for hard, medium and easy tasks.
            #[serde(skip_serializing_if = "Option::is_none")]
            hard_model: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            medium_model: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            easy_model: Option<String>,
            /// Whether the user lets this agent take tasks here, in any repository of this
            /// project.
            allowed: bool,
            /// The agent to use unless the user names another.
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            preferred: bool,
        }
        let rt = self.rt.clone();
        let scope = self.scope;
        let agents = tokio::task::spawn_blocking(move || {
            let scope = rt.home_scope(scope);
            let workers = rt.workers(scope);
            let preferred = rt.preferred_worker(scope);
            rt.agents()
                .into_iter()
                .map(|a| AgentView {
                    allowed: workers.contains(&a.name),
                    preferred: preferred.as_ref() == Some(&a.name),
                    hard_model: rt.difficulty_model(&a.name, Difficulty::Hard),
                    medium_model: rt.difficulty_model(&a.name, Difficulty::Medium),
                    easy_model: rt.difficulty_model(&a.name, Difficulty::Easy),
                    kind: serde_json::to_value(a.kind)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default(),
                    models: match rt.models(&a.name) {
                        Ok(m) if m.unknown.is_none() => m.describe(),
                        Ok(m) => format!(
                            "unknown ({}); any name is passed on",
                            m.unknown.unwrap_or_default()
                        ),
                        Err(e) => format!("unknown ({e})"),
                    },
                    default_model: rt.default_model(&a.name),
                    name: a.name,
                    mode: a.mode,
                    description: a.description,
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(err)?;
        to_json(&agents)
    }

    #[tool(
        description = "Create a task for a worker agent. It runs in its own git worktree \
        and branch. Starts immediately unless it has unfinished dependencies or start=false, \
        which holds it back until start_task. Returns the task (with its id)."
    )]
    async fn create_task(
        &self,
        Parameters(p): Parameters<CreateTaskParams>,
    ) -> Result<String, String> {
        let difficulty = match p.difficulty.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(d) => Some(Difficulty::parse(d).ok_or_else(|| {
                format!("difficulty must be \"easy\", \"medium\" or \"hard\", not \"{d}\"")
            })?),
        };
        let mut description = p.description;
        if difficulty == Some(Difficulty::Hard) {
            let reason = p.hard_reason.as_deref().map_or("", str::trim);
            if reason.is_empty() {
                return Err(
                    "a hard task needs `hard_reason`: what does the worker have to find out or \
                     decide that the brief cannot say? If there is nothing, make it \"medium\""
                        .into(),
                );
            }
            description.push_str(&format!("\n\nWhy this task is rated hard: {reason}"));
        }
        let note = p.note.as_deref().map(str::trim).filter(|n| !n.is_empty());
        let note = note.map(|n| self.own_task(n)).transpose()?;
        let project = match &note {
            // The note says which repository, unless `repo` contradicts it.
            Some(n) if p.repo.is_none() => self.rt.project(n.project_id).map_err(err)?,
            _ => self.repo(p.repo.as_deref())?,
        };
        if let Some(n) = note.as_ref().filter(|n| n.project_id != project.id) {
            return Err(format!(
                "note #{} was written for another repository. Create this task without `note`, \
                 and tell the user that the note can be deleted",
                n.number
            ));
        }
        let mut deps = Vec::new();
        for d in &p.depends_on {
            deps.push(self.own_task(d)?.id);
        }
        if p.model.is_some() {
            // Reading a CLI's model list can take seconds: keep it off the async workers
            // (the list is cached for the check in create_task).
            let (rt, agent) = (self.rt.clone(), p.agent.clone());
            let _ = tokio::task::spawn_blocking(move || rt.models(&agent)).await;
        }
        let task = self
            .rt
            .create_task(
                project.id,
                NewTask {
                    title: p.title,
                    description,
                    agent: p.agent,
                    mode: None,
                    depends_on: deps,
                    model: p.model,
                    difficulty,
                    workspace: match self.scope {
                        Scope::Workspace(w) => Some(w),
                        Scope::Project(_) => None,
                    },
                    note: note.map(|n| n.id),
                    held: !p.start.unwrap_or(true),
                },
            )
            .map_err(err)?;
        if p.start.unwrap_or(true) {
            self.rt.start_ready(project.id).map_err(err)?;
        }
        let task = self.rt.task(task.id).map_err(err)?;
        let dirty = self.rt.uncommitted_files(project.id).unwrap_or_default();
        if dirty.is_empty() {
            return to_json(&self.view(&task));
        }
        let mut view = serde_json::to_value(self.view(&task)).map_err(err)?;
        view["warning"] = serde_json::Value::String(format!(
            "{} has {} uncommitted file(s) ({}). Workers start from the last commit and \
             do not see them, and merging is blocked while they overlap the task's changes. \
             If the task depends on them, tell the user to commit first.",
            project.name,
            dirty.len(),
            orch_runtime::list_some(&dirty, 5)
        ));
        to_json(&view)
    }

    #[tool(
        description = "Block until all given tasks have stopped working (state review, done, \
        failed or cancelled) and none of them has a merge waiting for the user's approval, or \
        at most 45 seconds. Returns their current state and the outcome of merges the user \
        answered since, and the user's notes not planned yet (`open_notes`). A task in review \
        has `auto_merge`: true if the user lets it merge without being asked; if all_settled is false, call it again to keep waiting. About every 15 minutes while tasks are working it returns \
        at once with `status_update_due: true` and `running`, every working task of the project \
        (also ones you did not ask for) with `running_seconds` and `idle_seconds` (since its \
        agent's last activity): then tell the user how things stand. Prefer this over polling \
        get_task."
    )]
    async fn wait_for_tasks(
        &self,
        Parameters(p): Parameters<WaitParams>,
        given_up: CancellationToken,
    ) -> Result<String, String> {
        let ids = p
            .ids
            .iter()
            .map(|id| match self.own_task(id)? {
                t if t.state == TaskState::Note => Err(format!(
                    "#{} is a note, not a task: nothing works on it until you create a task \
                     from it",
                    t.number
                )),
                t => Ok(t.id),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let limit = self.call_limit.as_secs().max(1);
        let secs = p.timeout_seconds.unwrap_or(limit).clamp(1, limit);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        status::observe(&self.rt, self.scope, &self.clock);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            // Short slices so a merge the user answers is noticed within a second.
            let slice = remaining.min(Duration::from_secs(1));
            let started = tokio::time::Instant::now();
            let tasks = self.rt.wait_for(&ids, slice).await.map_err(err)?;
            let (merges, waiting) = self.take_merge_outcomes(&ids);
            let all_settled = tasks.iter().all(|t| t.state.is_settled()) && waiting.is_empty();
            let update = status::take_update(&self.rt, self.scope, &self.clock);
            if all_settled || !merges.is_empty() || remaining.is_zero() || update.is_some() {
                let notes = self.rt.open_notes(self.scope);
                let mut answer = serde_json::json!({
                    "open_notes": notes.iter().map(|t| self.view(t)).collect::<Vec<_>>(),
                    "all_settled": all_settled,
                    "tasks": tasks.iter().map(|t| self.detail(t)).collect::<Vec<_>>(),
                    "merges": merges,
                    "merges_awaiting_approval": waiting,
                });
                if let Some(running) = update {
                    let running: Vec<_> = running.iter().map(|t| self.running_view(t)).collect();
                    answer["status_update_due"] = true.into();
                    answer["running"] = serde_json::to_value(running).map_err(err)?;
                }
                // An interrupted call goes on here, but nobody reads its answer.
                if !given_up.is_cancelled() {
                    tasks.iter().for_each(|t| self.seen(t));
                }
                return to_json(&answer);
            }
            // wait_for returns at once when every task is settled; only merges are pending.
            let spent = started.elapsed();
            if spent < slice {
                tokio::time::sleep(slice - spent).await;
            }
        }
    }

    #[tool(
        description = "List every task of this project, in all its repositories \
        (oldest first), with its state, agent and result. State \"note\" is a bug or task the \
        user wrote down that you have not planned yet."
    )]
    async fn list_tasks(&self) -> Result<String, String> {
        let mut tasks = Vec::new();
        for p in self.projects() {
            tasks.extend(self.rt.store().list_tasks(p.id).map_err(err)?);
        }
        tasks.sort_by_key(|t| t.created_at);
        let views: Vec<TaskView> = tasks.iter().map(|t| self.view(t)).collect();
        to_json(&views)
    }

    #[tool(
        description = "Get the current state, result and error of one task. A task in review \
        has `auto_merge`: true if the user lets it merge without being asked."
    )]
    async fn get_task(&self, Parameters(p): Parameters<TaskIdParams>) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        let mut view = self.detail(&task);
        self.looked_at(&task);
        view.note = task.note;
        to_json(&view)
    }

    #[tool(
        description = "Read what a worker agent did, as a plain-text transcript (thinking is \
        omitted). Long output is cut to the most recent max_chars. The last line, next_seq, can \
        be passed as after_seq (minus one) to read only newer output."
    )]
    async fn read_task_output(
        &self,
        Parameters(p): Parameters<ReadOutputParams>,
    ) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        let events = self.rt.events(task.id, p.after_seq).map_err(err)?;
        let mut lines: Vec<String> = Vec::new();
        let mut last_was_text = false;
        for ev in &events {
            let mut is_text = false;
            match &ev.kind {
                AgentEventKind::UserMessage { text } => lines.push(format!("> {text}")),
                AgentEventKind::Text { text, delta } => {
                    is_text = true;
                    match lines.last_mut() {
                        Some(last) if *delta && last_was_text => last.push_str(text),
                        _ => lines.push(text.clone()),
                    }
                }
                // A sub-agent's report is the result of the call that started it.
                AgentEventKind::Thinking { .. }
                | AgentEventKind::SessionStarted { .. }
                | AgentEventKind::Subagent { .. }
                | AgentEventKind::SubagentStarted { .. }
                | AgentEventKind::SubagentEnded { .. } => continue,
                AgentEventKind::ToolStart { name, input, .. } => {
                    let input = input.to_string();
                    lines.push(format!(
                        "[tool {name}] {}",
                        input.chars().take(200).collect::<String>()
                    ));
                }
                AgentEventKind::ToolEnd {
                    output, is_error, ..
                } => {
                    let Some(output) = output else { continue };
                    let flag = if *is_error { " (error)" } else { "" };
                    lines.push(format!(
                        "[tool result{flag}] {}",
                        output.chars().take(300).collect::<String>()
                    ));
                }
                AgentEventKind::Result { success, text, .. } => {
                    let status = if *success { "success" } else { "failed" };
                    lines.push(format!(
                        "[finished: {status}] {}",
                        text.as_deref().unwrap_or("")
                    ));
                }
                AgentEventKind::Error { message } => lines.push(format!("[error] {message}")),
            }
            last_was_text = is_text;
        }
        let max = p.max_chars.unwrap_or(8000);
        let mut out = tail_chars(&lines.join("\n"), max);
        let next_seq = match events.last() {
            Some(ev) => ev.seq + 1,
            None => p.after_seq.map_or(0, |s| s + 1),
        };
        out.push_str(&format!("\nnext_seq: {next_seq}"));
        self.looked_at(&task);
        Ok(out)
    }

    #[tool(
        description = "Get the git diff of a task's branch against its base, to review the \
        changes before merging."
    )]
    async fn get_diff(&self, Parameters(p): Parameters<DiffParams>) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        let diff = self.rt.diff(task.id).map_err(err)?;
        self.looked_at(&task);
        if diff.is_empty() {
            return Ok("(no changes)".to_string());
        }
        let max = p.max_chars.unwrap_or(30000);
        let total = diff.chars().count();
        if total <= max {
            return Ok(diff);
        }
        let end = diff.char_indices().nth(max).map_or(diff.len(), |(i, _)| i);
        Ok(format!(
            "{}\n…(diff truncated, {total} chars total)",
            &diff[..end]
        ))
    }

    #[tool(
        description = "Send follow-up instructions to the agent of a task that is in review \
        (for example requested fixes). The task resumes running. Returns the task."
    )]
    async fn send_message(
        &self,
        Parameters(p): Parameters<SendMessageParams>,
    ) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        let task = self.rt.send_message(task.id, p.text).map_err(err)?;
        to_json(&self.view(&task))
    }

    #[tool(
        description = "Start a task in Backlog that was held back (create_task with \
        start=false). If its dependencies are not finished yet, it starts once they are. Refused \
        for notes and for tasks that are not in Backlog. Returns the task."
    )]
    async fn start_task(&self, Parameters(p): Parameters<TaskIdParams>) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        let task = self.rt.release_task(task.id).map_err(err)?;
        to_json(&self.view(&task))
    }

    #[tool(description = "Cancel a running or waiting task. Returns the task.")]
    async fn cancel_task(&self, Parameters(p): Parameters<TaskIdParams>) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        let task = self.rt.cancel_task(task.id).map_err(err)?;
        to_json(&self.view(&task))
    }

    #[tool(description = "Run a failed or cancelled task again from scratch. Returns the task.")]
    async fn retry_task(&self, Parameters(p): Parameters<TaskIdParams>) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        let task = self.rt.retry_task(task.id).map_err(err)?;
        to_json(&self.view(&task))
    }

    #[tool(
        description = "List the credential sets the user set up for logging in to test \
        environments: their names, the repositories whose tasks can use them, their variables and whether \
        they are entered right now. \
        Values are never shown to any AI."
    )]
    async fn list_credentials(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct SetView {
            name: String,
            /// The repositories whose tasks can use it.
            repos: Vec<String>,
            variables: Vec<String>,
            entered: bool,
        }
        // The project's sets, for all its repositories.
        let repos: Vec<String> = self.projects().into_iter().map(|p| p.name).collect();
        let sets: Vec<SetView> = self
            .rt
            .credential_sets(self.rt.home_scope(self.scope))
            .into_iter()
            .map(|s| SetView {
                entered: s.entered(),
                name: s.name,
                repos: repos.clone(),
                variables: s.fields.into_iter().map(|f| f.name).collect(),
            })
            .collect();
        to_json(&sets)
    }

    #[tool(
        description = "Save a handoff note for the next orchestrator session of this project \
        (replaces the last one). The next session gets it in its first message. Call it at the \
        end of a wrap-up."
    )]
    async fn save_handoff(
        &self,
        Parameters(p): Parameters<SaveHandoffParams>,
    ) -> Result<String, String> {
        let h = self.rt.save_handoff(self.scope, &p.note).map_err(err)?;
        Ok(format!(
            "Saved the handoff note ({} characters).",
            h.note.chars().count()
        ))
    }

    #[tool(
        description = "Merge a reviewed task's branch into the project branch it started from \
        (`base`). Only works for tasks in review, while that branch is checked out. Asks the user for approval first, unless they allowed \
        auto-merge in this project's Project settings; then it merges at once. A merge that conflicts is never made."
    )]
    async fn merge_task(&self, Parameters(p): Parameters<TaskIdParams>) -> Result<String, String> {
        let task = self.own_task(&p.id)?;
        self.seen(&task);
        let existing = self
            .merges
            .lock()
            .expect("merges lock")
            .get(&task.id)
            .cloned();
        let mut rx = match existing {
            // Asked before: wait on that request instead of asking the user again.
            Some(rx) => rx,
            None => {
                if task.state != TaskState::Review {
                    return Err(format!(
                        "task {} is not in review (state: {}); only reviewed tasks can be merged",
                        task.id,
                        TaskView::from(&task).state
                    ));
                }
                // Said before the user is asked for an approval that could not be carried out.
                self.rt.check_merge_branch(&task).map_err(err)?;
                let (tx, rx) = watch::channel(None);
                self.merges
                    .lock()
                    .expect("merges lock")
                    .insert(task.id, rx.clone());
                // Approval can take the user minutes; it runs on its own so the call can
                // return before the client's request timeout.
                let approval = self.approver.approve(&task);
                let rt = self.rt.clone();
                let id = task.id;
                tokio::spawn(async move {
                    let outcome = if approval.await {
                        tokio::task::spawn_blocking(move || merge_outcome(&rt, id))
                            .await
                            .unwrap_or_else(|e| Err(format!("merge failed: {e}")))
                    } else {
                        Err(
                            "The user declined the merge. Ask them, or leave the task in review."
                                .to_string(),
                        )
                    };
                    let _ = tx.send(Some(outcome));
                });
                rx
            }
        };
        let done = tokio::time::timeout(self.call_limit, rx.wait_for(|o| o.is_some())).await;
        match done {
            Ok(Ok(outcome)) => {
                let outcome = outcome.clone().expect("checked by wait_for");
                self.merges.lock().expect("merges lock").remove(&task.id);
                outcome
            }
            Ok(Err(_)) => {
                self.merges.lock().expect("merges lock").remove(&task.id);
                Err("the merge request was dropped; try merge_task again".to_string())
            }
            Err(_) => Ok(format!(
                "Waiting for the user to approve the merge of task {} in the app. It merges as \
                 soon as they approve. To learn the outcome, include this task in wait_for_tasks (it \
                 waits for the user's answer) or call merge_task on it again later (the user is \
                 not asked twice); meanwhile you can continue with other work.",
                task.id
            )),
        }
    }
}

/// Merge a reviewed task and describe the outcome for the model.
fn merge_outcome(rt: &Arc<Runtime>, id: TaskId) -> Result<String, String> {
    match rt.merge_task(id).map_err(err)? {
        orch_git::MergeOutcome::Merged { commit } => Ok(format!("merged as {commit}")),
        orch_git::MergeOutcome::UpToDate => Ok("nothing to merge".to_string()),
        orch_git::MergeOutcome::Conflict { files } => Err(format!(
            "merge conflict in: {}. The task stays in review; send_message the agent to \
            rebase/resolve, then try again.",
            files.join(", ")
        )),
    }
}

/// Keep the last `max` chars of `s` (char-boundary safe), marking the cut.
fn tail_chars(s: &str, max: usize) -> String {
    let total = s.chars().count();
    if total <= max {
        return s.to_string();
    }
    let start = s
        .char_indices()
        .nth(total - max)
        .map_or(s.len(), |(i, _)| i);
    format!("…(earlier output truncated)\n{}", &s[start..])
}

#[tool_handler(
    name = "halyard",
    instructions = "Tools to delegate coding work to worker AI agents and track it. Plan the work, \
        create tasks with complete instructions, wait_for_tasks, review results and diffs, send \
        follow-ups, and merge finished tasks (merges need the user's approval unless they \
        allowed auto-merge)."
)]
impl ServerHandler for OrchestratorTools {
    /// As `tool_handler` writes it, but the call counts as activity while it runs.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let _call = self.calls.begin();
        let call = ToolCallContext::new(self, request, context);
        Self::tool_router().call(call).await
    }
}
