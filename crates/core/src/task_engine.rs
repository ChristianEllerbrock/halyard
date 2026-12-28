//! Pure task state machine. No I/O.
//!
//! Legal transitions:
//!   Note     --Plan-->     Backlog     (the orchestrator made it a task)
//!   Backlog  --Start-->    Running
//!   Review   --Start-->    Running     (follow-up message)
//!   Running  --Complete--> Review
//!   Running  --Fail-->     Failed
//!   Backlog|Running|Review --Cancel--> Cancelled
//!   Review   --Merge-->    Done
//!   Failed|Cancelled --Retry--> Backlog

use crate::model::{Task, TaskState};
use chrono::{DateTime, Utc};

#[derive(Debug, Clone, PartialEq)]
pub enum TaskAction {
    Plan,
    Start,
    Complete {
        result: Option<String>,
        cost_usd: Option<f64>,
        tokens: Option<u64>,
    },
    Fail {
        error: String,
    },
    Cancel,
    Merge,
    Retry,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("illegal transition: {action} from {from:?}")]
pub struct TransitionError {
    pub from: TaskState,
    pub action: &'static str,
}

impl TaskAction {
    pub fn name(&self) -> &'static str {
        match self {
            TaskAction::Plan => "plan",
            TaskAction::Start => "start",
            TaskAction::Complete { .. } => "complete",
            TaskAction::Fail { .. } => "fail",
            TaskAction::Cancel => "cancel",
            TaskAction::Merge => "merge",
            TaskAction::Retry => "retry",
        }
    }
}

/// The state `action` leads to from `from`, or an error if illegal.
pub fn next_state(from: TaskState, action: &TaskAction) -> Result<TaskState, TransitionError> {
    use TaskState::*;
    match (from, action) {
        (Note, TaskAction::Plan) => Ok(Backlog),
        (Backlog, TaskAction::Start) | (Review, TaskAction::Start) => Ok(Running),
        (Running, TaskAction::Complete { .. }) => Ok(Review),
        (Running, TaskAction::Fail { .. }) => Ok(Failed),
        (Backlog | Running | Review, TaskAction::Cancel) => Ok(Cancelled),
        (Review, TaskAction::Merge) => Ok(Done),
        (Failed | Cancelled, TaskAction::Retry) => Ok(Backlog),
        _ => Err(TransitionError {
            from,
            action: action.name(),
        }),
    }
}

/// Apply `action` to `task`: sets state and updated_at = now. Complete sets result/cost_usd
/// and clears error; Fail sets error; Start and Retry clear error; Start, Cancel and Retry
/// end a hold (only a Backlog task is held, and a retry is a request to run it); others leave
/// fields.
/// On error, `task` is unchanged.
pub fn apply(
    task: &mut Task,
    action: TaskAction,
    now: DateTime<Utc>,
) -> Result<(), TransitionError> {
    let next = next_state(task.state, &action)?;
    task.state = next;
    task.updated_at = now;
    match action {
        TaskAction::Complete {
            result,
            cost_usd,
            tokens,
        } => {
            task.result = result;
            task.cost_usd = cost_usd;
            task.tokens = tokens;
            task.error = None;
        }
        TaskAction::Fail { error } => task.error = Some(error),
        TaskAction::Start | TaskAction::Retry => {
            task.error = None;
            task.held = false;
        }
        TaskAction::Cancel => task.held = false,
        TaskAction::Plan | TaskAction::Merge => {}
    }
    Ok(())
}

/// Whether `task` may start as far as its dependency `dep` goes. Within a project the
/// dependency only has to reach review; one in another repository must be merged, since the
/// task builds on that repository's accepted code.
pub fn dependency_met(task: &Task, dep: &Task) -> bool {
    match dep.state {
        TaskState::Done => true,
        TaskState::Review => dep.project_id == task.project_id,
        _ => false,
    }
}
