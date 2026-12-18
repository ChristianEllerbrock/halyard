//! The MCP tools the orchestrator AI uses to plan, delegate and monitor work.
//!
//! Every tool returns `Result<String, String>`: Ok is JSON or text for the model, Err becomes an
//! MCP tool error (is_error = true) with a message the model can act on.

use orch_core::model::{AgentEventKind, AgentMode, ProjectId, Task, TaskId};
use orch_runtime::{NewTask, Runtime};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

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
    pub(crate) project: ProjectId,
    pub(crate) approver: Arc<dyn MergeApprover>,
}

impl OrchestratorTools {
    pub fn new(rt: Arc<Runtime>, project: ProjectId, approver: Arc<dyn MergeApprover>) -> Self {
        Self {
            rt,
            project,
            approver,
        }
    }

    /// Parse an id and check the task belongs to this server's project.
    pub(crate) fn own_task(&self, id: &str) -> Result<Task, String> {
        let id: TaskId = id
            .trim()
            .parse()
            .map_err(|_| format!("'{id}' is not a task id"))?;
        let task = self.rt.task(id).map_err(err)?;
        if task.project_id != self.project {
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
    title: String,
    agent: String,
    state: String,
    depends_on: Vec<String>,
    branch: Option<String>,
    result: Option<String>,
    error: Option<String>,
    cost_usd: Option<f64>,
}

impl From<&Task> for TaskView {
    fn from(t: &Task) -> Self {
        Self {
            id: t.id.to_string(),
            title: t.title.clone(),
            agent: t.agent.clone(),
            state: serde_json::to_value(t.state)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default(),
            depends_on: t.depends_on.iter().map(|d| d.to_string()).collect(),
            branch: t.branch.clone(),
            result: t.result.clone(),
            error: t.error.clone(),
            cost_usd: t.cost_usd,
        }
    }
}

// ----- parameters -----

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CreateTaskParams {
    /// Short title shown on the task board.
    pub title: String,
    /// Complete, self-contained instructions for the worker agent. It cannot see this
    /// conversation; include goals, constraints, relevant files and the definition of done.
    pub description: String,
    /// Agent name from list_agents.
    pub agent: String,
    /// Ids of tasks that must reach review/done before this one starts.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Start right away when dependencies allow (default true).
    #[serde(default)]
    pub start: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitParams {
    /// Task ids to wait for.
    pub ids: Vec<String>,
    /// Seconds to wait at most (default 300, max 1800).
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
pub struct DiffParams {
    /// Task id.
    pub id: String,
    /// Max characters of diff to return (default 30000).
    #[serde(default)]
    pub max_chars: Option<usize>,
}

const DEFAULT_WAIT_SECS: u64 = 300;
const MAX_WAIT_SECS: u64 = 1800;

#[tool_router]
impl OrchestratorTools {
    #[tool(description = "List the worker agents you can assign tasks to, with their strengths.")]
    async fn list_agents(&self) -> Result<String, String> {
        #[derive(Serialize)]
        struct AgentView {
            name: String,
            kind: String,
            mode: AgentMode,
            description: String,
        }
        let agents: Vec<_> = self
            .rt
            .agents()
            .into_iter()
            .map(|a| AgentView {
                kind: serde_json::to_value(a.kind)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
                name: a.name,
                mode: a.mode,
                description: a.description,
            })
            .collect();
        to_json(&agents)
    }

    #[tool(
        description = "Create a task for a worker agent. It runs in its own git worktree \
        and branch. Starts immediately unless it has unfinished dependencies or start=false. \
        Returns the task (with its id)."
    )]
    async fn create_task(
        &self,
        Parameters(p): Parameters<CreateTaskParams>,
    ) -> Result<String, String> {
        let mut deps = Vec::new();
        for d in &p.depends_on {
            deps.push(self.own_task(d)?.id);
        }
        let task = self
            .rt
            .create_task(
                self.project,
                NewTask {
                    title: p.title,
                    description: p.description,
                    agent: p.agent,
                    mode: None,
                    depends_on: deps,
                },
            )
            .map_err(err)?;
        if p.start.unwrap_or(true) {
            self.rt.start_ready(self.project).map_err(err)?;
        }
        let task = self.rt.task(task.id).map_err(err)?;
        to_json(&TaskView::from(&task))
    }

    #[tool(
        description = "Block until all given tasks have stopped working (state review, done, \
        failed or cancelled) or the timeout passes. Returns their current state. Prefer this over \
        polling get_task."
    )]
    async fn wait_for_tasks(
        &self,
        Parameters(p): Parameters<WaitParams>,
    ) -> Result<String, String> {
        let ids = p
            .ids
            .iter()
            .map(|id| self.own_task(id).map(|t| t.id))
            .collect::<Result<Vec<_>, _>>()?;
        let secs = p
            .timeout_seconds
            .unwrap_or(DEFAULT_WAIT_SECS)
            .clamp(1, MAX_WAIT_SECS);
        let tasks = self
            .rt
            .wait_for(&ids, Duration::from_secs(secs))
            .await
            .map_err(err)?;
        let all_settled = tasks.iter().all(|t| t.state.is_settled());
        to_json(&serde_json::json!({
            "all_settled": all_settled,
            "tasks": tasks.iter().map(TaskView::from).collect::<Vec<_>>(),
        }))
    }

    // HANDLERS-BELOW: list_tasks, get_task, read_task_output, get_diff, send_message,
    // cancel_task, retry_task, merge_task
}

#[tool_handler(
    name = "orchestrator",
    instructions = "Tools to delegate coding work to worker AI agents and track it. Plan the work, \
        create tasks with complete instructions, wait_for_tasks, review results and diffs, send \
        follow-ups, and merge finished tasks (merges need the user's approval)."
)]
impl ServerHandler for OrchestratorTools {}

#[allow(dead_code)]
fn _transcript_kinds_used(_: AgentEventKind) {}
