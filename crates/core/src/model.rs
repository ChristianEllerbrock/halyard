//! Domain model shared by every crate. This is the contract: change it only deliberately.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
            /// Last 8 hex chars (the random part of a UUIDv7), used in branch and folder names.
            /// Not the first chars: those are the timestamp and collide for ids made together.
            pub fn short(&self) -> String {
                let s = self.0.simple().to_string();
                s[s.len() - 8..].to_string()
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }

        impl std::str::FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
    };
}

id_type!(ProjectId);
id_type!(TaskId);
id_type!(WorkspaceId);

/// Several projects that belong together (a frontend and its backend, say), worked on by one
/// orchestrator. Every task still belongs to one project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    /// Its projects in the user's order; the orchestrator runs in the first one's folder.
    pub projects: Vec<ProjectId>,
    /// Name of the agent acting as the workspace's orchestrator.
    pub orchestrator_agent: String,
    pub created_at: DateTime<Utc>,
}

/// What an orchestrator (and the main window) works on: one project, or a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project(ProjectId),
    Workspace(WorkspaceId),
}

impl Scope {
    /// Settings key of one of the scope's values: "project.<id>.<name>" or
    /// "workspace.<id>.<name>".
    pub fn key(&self, name: &str) -> String {
        match self {
            Scope::Project(id) => format!("project.{id}.{name}"),
            Scope::Workspace(id) => format!("workspace.{id}.{name}"),
        }
    }
}

impl From<ProjectId> for Scope {
    fn from(id: ProjectId) -> Self {
        Scope::Project(id)
    }
}

impl From<WorkspaceId> for Scope {
    fn from(id: WorkspaceId) -> Self {
        Scope::Workspace(id)
    }
}

/// A git repository the user works on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    /// Absolute path of the main checkout.
    pub root: PathBuf,
    /// Name of the agent (see `AgentSpec::name`) acting as this project's orchestrator.
    pub orchestrator_agent: String,
    pub created_at: DateTime<Utc>,
}

/// How a worker agent is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Non-interactive run with streamed JSON output (`-p --output-format stream-json`).
    #[default]
    Headless,
    /// The CLI's own TUI inside a PTY.
    Interactive,
    /// A session over the Agent Client Protocol (JSON-RPC on stdio, e.g. `agy acp`):
    /// structured updates and permission requests instead of a print-mode stream.
    Acp,
}

/// How demanding a task is, as the orchestrator judged it; picks the AI's model for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Difficulty {
    /// Open design questions, bugs of unknown cause, changes to the architecture.
    Hard,
    /// The normal case: a clear feature or fix that follows what the project has.
    Medium,
    /// Mechanical, well specified, small.
    Easy,
}

impl Difficulty {
    pub fn as_str(self) -> &'static str {
        match self {
            Difficulty::Hard => "hard",
            Difficulty::Medium => "medium",
            Difficulty::Easy => "easy",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "hard" => Some(Difficulty::Hard),
            "medium" => Some(Difficulty::Medium),
            "easy" => Some(Difficulty::Easy),
            _ => None,
        }
    }
}

/// What a note is about, as the user filed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    Bug,
    Task,
}

/// What the user wrote on the board for the orchestrator. It stays with the task the note
/// became, whose own title and description the orchestrator writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub kind: NoteKind,
    pub title: String,
    pub text: String,
}

/// Which built-in adapter parses the CLI's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Claude,
    Grok,
    Agy,
    Copilot,
}

/// A configured agent, loaded from agents.toml.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSpec {
    /// Unique, user-facing name, e.g. "claude" or "grok-fast".
    pub name: String,
    pub kind: AgentKind,
    /// Executable to run; defaults to the kind's usual binary name.
    pub command: String,
    #[serde(default)]
    pub mode: AgentMode,
    /// Extra CLI arguments appended to every invocation (e.g. `--model x`).
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// Let the agent edit files and run tools without asking. Safe-ish because it works in its own worktree.
    #[serde(default = "default_true")]
    pub auto_approve: bool,
    /// Short description shown to the orchestrator AI to help it pick agents.
    #[serde(default)]
    pub description: String,
}

fn default_true() -> bool {
    true
}

/// Lifecycle of a task. Legal transitions are defined in `task_engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Written down by the user; the orchestrator has not planned it yet. It has no agent and
    /// never starts by itself.
    Note,
    /// Created, not started (e.g. waiting on dependencies).
    Backlog,
    /// Agent process is running.
    Running,
    /// Agent finished successfully; changes await review/merge.
    Review,
    /// Merged (or accepted without changes).
    Done,
    /// Agent errored or exited abnormally.
    Failed,
    /// Cancelled by the user or orchestrator.
    Cancelled,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
    /// True once the agent has stopped working (Review counts: the orchestrator can act on it).
    pub fn is_settled(self) -> bool {
        self.is_terminal() || self == Self::Review
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub project_id: ProjectId,
    /// Per-project task number (#1, #2, …), given by the store when the task is created.
    #[serde(default)]
    pub number: u32,
    pub title: String,
    /// Full instructions given to the worker agent.
    pub description: String,
    /// `AgentSpec::name` of the assigned agent.
    pub agent: String,
    pub mode: AgentMode,
    pub state: TaskState,
    /// Git branch, `halyard/<short-id>`; set when the worktree is created.
    pub branch: Option<String>,
    /// The project branch the task starts from and is merged into: the one checked out when
    /// it was created. `None` for older tasks and notes: the one checked out at the time.
    #[serde(default)]
    pub base: Option<String>,
    pub worktree: Option<PathBuf>,
    /// The CLI's own session/conversation id, used to resume for follow-up messages.
    pub session_id: Option<String>,
    pub depends_on: Vec<TaskId>,
    /// Final answer text of the last run.
    pub result: Option<String>,
    pub error: Option<String>,
    pub cost_usd: Option<f64>,
    /// Input + output tokens summed over all runs of the task, when reported.
    #[serde(default)]
    pub tokens: Option<u64>,
    /// The project branch's commit right after the task was merged: a merge commit, or the
    /// task's last commit after a fast-forward (its branch is deleted then, so this is how
    /// its changes stay viewable).
    #[serde(default)]
    pub merged_commit: Option<String>,
    /// The project branch's commit right before the merge; the task's changes are what lies
    /// between the two. `None` for tasks merged before this was recorded, all of which have
    /// a merge commit.
    #[serde(default)]
    pub merged_from: Option<String>,
    /// The model the task runs on (`--model`); the CLI's default when `None`.
    #[serde(default)]
    pub model: Option<String>,
    /// How demanding the orchestrator judged the task (chooses the model); `None`: not said.
    #[serde(default)]
    pub difficulty: Option<Difficulty>,
    /// The workspace whose orchestrator created the task; `None`: the project's own.
    /// May name a workspace that was deleted since.
    #[serde(default)]
    pub workspace_id: Option<WorkspaceId>,
    /// The user's note the task came from; `None`: the orchestrator's own task.
    #[serde(default)]
    pub note: Option<Note>,
    /// Held back (`create_task` with `start: false`): a Backlog task that nothing starts by
    /// itself, until it is released on purpose.
    #[serde(default)]
    pub held: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A normalized event emitted by any agent adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEventKind {
    /// The CLI reported its session id (and model, if known).
    SessionStarted {
        session_id: String,
        model: Option<String>,
    },
    /// A user prompt (echoed by the CLI, or sent by us as a follow-up).
    UserMessage {
        text: String,
    },
    /// Assistant text. `delta == true` means append to the previous text event of the same turn.
    Text {
        text: String,
        delta: bool,
    },
    /// Reasoning text; same delta semantics as `Text`.
    Thinking {
        text: String,
        delta: bool,
    },
    /// A tool call started. `input` is the tool's arguments as JSON.
    ToolStart {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    /// A tool call finished. `id` matches the `ToolStart`.
    ToolEnd {
        id: String,
        name: Option<String>,
        output: Option<String>,
        is_error: bool,
    },
    /// Something a sub-agent did; `id` is the tool call that started it. Kept apart, so that
    /// its messages are never taken for the agent's own.
    Subagent {
        id: String,
        event: Box<AgentEventKind>,
    },
    /// The CLI reports when the sub-agent of tool call `id` ends: `SubagentEnded` follows. The
    /// call itself may end at once (a sub-agent in the background).
    SubagentStarted {
        id: String,
    },
    /// `text` is the sub-agent's report, if the CLI gave one.
    SubagentEnded {
        id: String,
        success: bool,
        text: Option<String>,
    },
    /// The run finished. `text` is the final answer.
    Result {
        success: bool,
        text: Option<String>,
        cost_usd: Option<f64>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentEvent {
    pub task_id: TaskId,
    /// Monotonic per task, starting at 0.
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub kind: AgentEventKind,
}
