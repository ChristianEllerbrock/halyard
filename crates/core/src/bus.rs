//! In-process event bus. The UI, MCP server and runtime all subscribe to it.

use crate::model::{AgentEvent, Project, ProjectId, Scope, Task, TaskId, Workspace, WorkspaceId};
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
// Events are few and short-lived; boxing the task would only burden every reader.
#[allow(clippy::large_enum_variant)]
pub enum BusEvent {
    ProjectChanged(Project),
    /// A project was removed from Halyard, with its tasks.
    ProjectRemoved(ProjectId),
    /// A workspace was created, renamed, or its projects changed.
    WorkspaceChanged(Workspace),
    WorkspaceRemoved(WorkspaceId),
    /// A task was created or any of its fields changed. Carries the full new value.
    TaskChanged(Task),
    /// The user deleted a note.
    NoteDeleted(TaskId),
    /// The orchestrator read a task that is in review (its state, output or diff).
    TaskLookedAt(TaskId),
    /// The orchestrator learned that a task is in review or failed: it read the task, asked to
    /// merge it, or was told by `wait_for_tasks`, which does not count as looking at it.
    TaskSeen(TaskId),
    Agent(AgentEvent),
    /// The orchestrator asked to merge a task; the UI must call `approve_merge`/`reject_merge`.
    MergeRequested {
        task_id: TaskId,
    },
    /// The orchestrator of a project or workspace saved its handoff note (the end of a
    /// wrap-up).
    HandoffSaved(Scope),
    /// Credential sets, whether they are entered, or who waits for them changed.
    CredentialsChanged,
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<BusEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }
    /// Publish to all current subscribers. No subscribers is not an error.
    pub fn publish(&self, event: BusEvent) {
        let _ = self.tx.send(event);
    }
    pub fn subscribe(&self) -> broadcast::Receiver<BusEvent> {
        self.tx.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(4096)
    }
}
