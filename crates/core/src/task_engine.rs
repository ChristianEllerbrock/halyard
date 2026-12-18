//! Pure task state machine. No I/O.
//!
//! Legal transitions:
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
    Start,
    Complete { result: Option<String>, cost_usd: Option<f64> },
    Fail { error: String },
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
    pub fn name(&self) -> &'static str { todo!() }
}

/// The state `action` leads to from `from`, or an error if illegal.
pub fn next_state(from: TaskState, action: &TaskAction) -> Result<TaskState, TransitionError> { todo!() }

/// Apply `action` to `task`: sets state and updated_at = now. Complete sets result/cost_usd
/// and clears error; Fail sets error; Start and Retry clear error; others leave fields.
/// On error, `task` is unchanged.
pub fn apply(task: &mut Task, action: TaskAction, now: DateTime<Utc>) -> Result<(), TransitionError> { todo!() }
