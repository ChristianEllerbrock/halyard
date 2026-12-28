//! Whether an orchestrator is inside a tool call. A call such as `wait_for_tasks` blocks for a
//! while, perhaps with a still screen, so its terminal's output alone does not show that the
//! orchestrator is active.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The tool calls of one server, of all its sessions.
#[derive(Debug, Default)]
pub(crate) struct CallActivity(Mutex<Calls>);

#[derive(Debug, Default)]
struct Calls {
    running: usize,
    last_end: Option<Instant>,
}

impl CallActivity {
    /// A call starts; it ends when the result is dropped, also if the client gives up on it.
    pub(crate) fn begin(self: &Arc<Self>) -> Call {
        self.0.lock().expect("calls lock").running += 1;
        Call(self.clone())
    }

    /// Time since the last call ended: zero while one runs, `None` before the first.
    pub(crate) fn idle_for(&self) -> Option<Duration> {
        let calls = self.0.lock().expect("calls lock");
        if calls.running > 0 {
            return Some(Duration::ZERO);
        }
        calls.last_end.map(|at| at.elapsed())
    }
}

pub(crate) struct Call(Arc<CallActivity>);

impl Drop for Call {
    fn drop(&mut self) {
        let mut calls = self.0.0.lock().expect("calls lock");
        calls.running -= 1;
        calls.last_end = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_only_between_calls() {
        let activity = Arc::new(CallActivity::default());
        assert_eq!(activity.idle_for(), None);
        let (first, second) = (activity.begin(), activity.begin());
        drop(first);
        assert_eq!(activity.idle_for(), Some(Duration::ZERO));
        drop(second);
        std::thread::sleep(Duration::from_millis(5));
        assert!(activity.idle_for().unwrap() >= Duration::from_millis(5));
    }
}
