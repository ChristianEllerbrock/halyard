//! When the orchestrator owes the user a status update on long-running tasks. A model cannot
//! measure time, so the server of each orchestrator keeps it and says so in `wait_for_tasks`.

use orch_core::bus::BusEvent;
use orch_core::model::{Scope, Task, TaskState};
use orch_runtime::Runtime;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

/// How often the user hears how long-running tasks stand.
pub(crate) const UPDATE_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// The timing rule: an update is due one interval after the later of the last reported one and
/// the moment since when some task has been working without a break.
#[derive(Debug)]
pub(crate) struct UpdateClock {
    interval: Duration,
    /// Where the current interval started; `None` while nothing is working.
    since: Option<Instant>,
}

impl UpdateClock {
    pub(crate) fn new(interval: Duration) -> Self {
        Self {
            interval,
            since: None,
        }
    }

    /// Note whether any task is working at `now`.
    pub(crate) fn observe(&mut self, now: Instant, working: bool) {
        if !working {
            self.since = None;
        } else if self.since.is_none() {
            self.since = Some(now);
        }
    }

    pub(crate) fn is_due(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| now.saturating_duration_since(since) >= self.interval)
    }

    /// Whether an update is due; if so it counts as reported and the next interval starts, so
    /// that a long gap brings one update, not several.
    pub(crate) fn take_due(&mut self, now: Instant) -> bool {
        let due = self.is_due(now);
        if due {
            self.since = Some(now);
        }
        due
    }
}

/// The clock of one server, shared by all its sessions.
pub(crate) type SharedClock = Arc<Mutex<UpdateClock>>;

pub(crate) fn shared_clock(interval: Duration) -> SharedClock {
    Arc::new(Mutex::new(UpdateClock::new(interval)))
}

/// The scope's tasks an agent is working on now (waiting for the user is not working).
fn working_tasks(rt: &Runtime, scope: Scope) -> Vec<Task> {
    let mut tasks: Vec<Task> = rt
        .projects_in(scope)
        .iter()
        .flat_map(|p| rt.store().list_tasks(p.id).unwrap_or_default())
        .filter(|t| t.state == TaskState::Running)
        .collect();
    tasks.sort_by_key(|t| t.created_at);
    tasks
}

/// Tell the clock what is working now, and return it. The tasks are read under the clock's
/// lock, so that an older reading never overwrites a newer one.
pub(crate) fn observe(rt: &Runtime, scope: Scope, clock: &SharedClock) -> Vec<Task> {
    let mut clock = clock.lock().expect("clock lock");
    let tasks = working_tasks(rt, scope);
    clock.observe(Instant::now(), !tasks.is_empty());
    tasks
}

/// The working tasks if an update is due now, which then counts as reported.
pub(crate) fn take_update(rt: &Runtime, scope: Scope, clock: &SharedClock) -> Option<Vec<Task>> {
    // Cheap while nothing is due: the tasks are only read when it may be.
    if !clock.lock().expect("clock lock").is_due(Instant::now()) {
        return None;
    }
    let tasks = observe(rt, scope, clock);
    let due = clock.lock().expect("clock lock").take_due(Instant::now());
    due.then_some(tasks)
}

/// Keep the clock informed of when tasks start and stop, also while the orchestrator is not
/// calling: otherwise a break between two calls would go unnoticed.
pub(crate) fn watch(rt: Arc<Runtime>, scope: Scope, clock: SharedClock, stop: CancellationToken) {
    let mut events = rt.bus().subscribe();
    observe(&rt, scope, &clock);
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                _ = stop.cancelled() => break,
                event = events.recv() => event,
            };
            match event {
                // Agents' output changes no task's state, and there is a lot of it.
                Ok(BusEvent::Agent(_)) => {}
                Ok(_) | Err(RecvError::Lagged(_)) => {
                    observe(&rt, scope, &clock);
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    /// A clock and a function for "so many minutes after the start".
    fn clock() -> (UpdateClock, impl Fn(u32) -> Instant) {
        let start = Instant::now();
        (UpdateClock::new(UPDATE_INTERVAL), move |m| start + MIN * m)
    }

    #[test]
    fn not_due_before_fifteen_minutes() {
        let (mut c, at) = clock();
        assert!(!c.take_due(at(100)), "nothing is working");
        c.observe(at(0), true);
        c.observe(at(10), true);
        assert!(!c.take_due(at(14)));
        assert!(c.is_due(at(15)));
    }

    #[test]
    fn due_once_and_again_after_fifteen_more() {
        let (mut c, at) = clock();
        c.observe(at(0), true);
        assert!(c.take_due(at(16)));
        assert!(!c.take_due(at(16)));
        assert!(!c.take_due(at(30)), "counted from the report");
        assert!(c.take_due(at(31)));
    }

    #[test]
    fn starts_afresh_after_a_break() {
        let (mut c, at) = clock();
        c.observe(at(0), true);
        c.observe(at(10), false);
        assert!(!c.take_due(at(40)), "nothing is working");
        c.observe(at(40), true);
        assert!(!c.take_due(at(54)));
        assert!(c.take_due(at(55)));
    }

    #[test]
    fn one_update_after_a_long_gap() {
        let (mut c, at) = clock();
        c.observe(at(0), true);
        assert!(c.take_due(at(300)));
        assert!(!c.take_due(at(300)));
        assert!(!c.take_due(at(314)));
    }
}
