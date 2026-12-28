//! What becomes of a task in review: whether its orchestrator deals with it, or the user has to
//! do something.

use std::time::Duration;

/// An orchestrator that was quiet for less than this is active: its terminal printed
/// something or it was inside a tool call. Claude Code redraws its spinner many times a second
/// while it works; other CLIs may print less often, and a model can think for a while between
/// two tool calls. Long enough to bridge such gaps, so that the number on Board does not
/// flicker, and short enough that a question for the user shows soon.
pub const ACTIVE_WITHIN: Duration = Duration::from_secs(30);

/// How a task in review stands with its orchestrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Review {
    /// It is active and has looked at the task.
    Reviewing,
    /// It is active and has not come to the task yet.
    Queued,
    /// It runs but does nothing: probably it waits for the user.
    Idle,
    /// None runs for the task's project.
    NoOrchestrator,
}

impl Review {
    /// `quiet` is how long the orchestrator has done nothing, `None` if none runs. `looked`:
    /// whether it read the task since that entered review.
    pub fn of(quiet: Option<Duration>, looked: bool) -> Review {
        match quiet {
            None => Review::NoOrchestrator,
            Some(quiet) if quiet >= ACTIVE_WITHIN => Review::Idle,
            Some(_) if looked => Review::Reviewing,
            Some(_) => Review::Queued,
        }
    }

    /// Whether the user has to do something.
    pub fn waits_for_user(self) -> bool {
        matches!(self, Review::Idle | Review::NoOrchestrator)
    }

    /// The status on the task's card.
    pub fn text(self) -> &'static str {
        match self {
            Review::Reviewing => "Orchestrator is reviewing",
            Review::Queued => "Waiting for the orchestrator",
            Review::Idle => "Orchestrator is idle, check its tab",
            Review::NoOrchestrator => "No orchestrator running",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_depends_on_the_orchestrator() {
        let busy = Some(Duration::ZERO);
        let almost = Some(ACTIVE_WITHIN - Duration::from_millis(1));
        for quiet in [busy, almost] {
            assert_eq!(Review::of(quiet, true), Review::Reviewing);
            assert_eq!(Review::of(quiet, false), Review::Queued);
        }
        for looked in [true, false] {
            assert_eq!(Review::of(Some(ACTIVE_WITHIN), looked), Review::Idle);
            assert_eq!(Review::of(None, looked), Review::NoOrchestrator);
        }
    }

    #[test]
    fn only_a_stopped_or_missing_orchestrator_is_for_the_user() {
        assert!(!Review::Reviewing.waits_for_user());
        assert!(!Review::Queued.waits_for_user());
        assert!(Review::Idle.waits_for_user());
        assert!(Review::NoOrchestrator.waits_for_user());
    }
}
