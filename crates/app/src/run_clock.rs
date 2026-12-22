//! How long a task's agent has worked: the sum of its runs (the first run and each
//! follow-up), each from its first event to its result. Fed event by event, so the model
//! keeps one per task without reading the database again.

use chrono::{DateTime, Utc};
use orch_core::model::{AgentEvent, AgentEventKind};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunClock {
    /// Seconds of the runs that finished.
    finished: i64,
    /// The first event of the run in progress.
    start: Option<DateTime<Utc>>,
    /// The latest event of the run in progress.
    last: Option<DateTime<Utc>>,
    /// The run in progress reported an error.
    failed: bool,
    runs: u32,
    /// The model the CLI last reported running on.
    model: Option<String>,
}

impl RunClock {
    pub fn push(&mut self, e: &AgentEvent) {
        if let AgentEventKind::SessionStarted { model: Some(m), .. } = &e.kind {
            self.model = Some(m.clone());
        }
        // A run that failed without a result counts up to its last event before the error: the
        // error of a run that Halyard's end cut off comes only with the next start.
        if matches!(e.kind, AgentEventKind::Error { .. }) {
            self.failed = self.start.is_some();
            return;
        }
        // The next prompt starts a new run. Anything else means that the error did not end
        // this one (such as a line of output that could not be read).
        if std::mem::take(&mut self.failed)
            && matches!(e.kind, AgentEventKind::UserMessage { .. })
            && let (Some(start), Some(last)) = (self.start.take(), self.last.take())
        {
            self.finished += (last - start).num_seconds().max(0);
        }
        let start = *self.start.get_or_insert(e.at);
        self.last = Some(e.at);
        if matches!(e.kind, AgentEventKind::Result { .. }) {
            self.finished += (e.at - start).num_seconds().max(0);
            self.start = None;
            self.last = None;
            self.runs += 1;
        }
    }

    /// Seconds worked by `now`. A run without a result counts up to `now` while the task
    /// is `running`, else up to its last event (the app was closed during it).
    pub fn seconds(&self, running: bool, now: DateTime<Utc>) -> i64 {
        let open = match (self.start, self.last) {
            (Some(s), _) if running => (now - s).num_seconds().max(0),
            (Some(s), Some(l)) => (l - s).num_seconds().max(0),
            _ => 0,
        };
        self.finished + open
    }

    /// Finished runs.
    pub fn runs(&self) -> u32 {
        self.runs
    }

    /// The model the CLI last reported, if any.
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Whether the agent ever started.
    pub fn started(&self) -> bool {
        self.runs > 0 || self.start.is_some()
    }
}

/// "9s", "1m 12s", "2h 5m".
pub fn fmt_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    }
}

/// As [`fmt_duration`], but with the seconds after an hour too: "2h 5m 7s".
pub fn fmt_exact(secs: i64) -> String {
    let s = secs.max(0);
    if s < 3600 {
        fmt_duration(s)
    } else {
        format!("{}h {}m {}s", s / 3600, (s % 3600) / 60, s % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orch_core::model::TaskId;

    fn ev(secs: i64, result: bool) -> AgentEvent {
        AgentEvent {
            task_id: TaskId::default(),
            seq: secs as u64,
            at: DateTime::from_timestamp(1_000 + secs, 0).unwrap(),
            kind: if result {
                AgentEventKind::Result {
                    success: true,
                    text: None,
                    cost_usd: None,
                    input_tokens: None,
                    output_tokens: None,
                }
            } else {
                AgentEventKind::Text {
                    text: String::new(),
                    delta: false,
                }
            },
        }
    }

    #[test]
    fn runs_add_up_and_the_open_one_counts_while_running() {
        let mut c = RunClock::default();
        assert!(!c.started());
        for (t, r) in [(0, false), (5, false), (9, true), (100, false), (110, true)] {
            c.push(&ev(t, r));
        }
        assert_eq!((c.runs(), c.seconds(false, Utc::now())), (2, 19));
        c.push(&ev(200, false));
        c.push(&ev(203, false));
        let now = DateTime::from_timestamp(1_000 + 230, 0).unwrap();
        assert_eq!(c.seconds(true, now), 19 + 30);
        // Not running any more (app closed mid-run): up to the last event.
        assert_eq!(c.seconds(false, now), 19 + 3);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(fmt_duration(9), "9s");
        assert_eq!(fmt_duration(72), "1m 12s");
        assert_eq!(fmt_duration(7500), "2h 5m");
        assert_eq!(fmt_exact(72), "1m 12s");
        assert_eq!(fmt_exact(7507), "2h 5m 7s");
    }

    #[test]
    fn a_cut_off_run_does_not_count_the_time_until_its_retry() {
        let mut c = RunClock::default();
        c.push(&ev(0, false));
        c.push(&ev(10, false));
        // Halyard starts again an hour later and reports the interruption.
        c.push(&AgentEvent {
            kind: AgentEventKind::Error {
                message: "Interrupted".into(),
            },
            ..ev(3600, false)
        });
        assert_eq!(c.seconds(false, Utc::now()), 10);
        c.push(&AgentEvent {
            kind: AgentEventKind::UserMessage {
                text: "Again".into(),
            },
            ..ev(7200, false)
        });
        c.push(&ev(7205, true));
        assert_eq!((c.runs(), c.seconds(false, Utc::now())), (1, 15));
        // An error in the middle of a run does not end it.
        c.push(&ev(8000, false));
        c.push(&AgentEvent {
            kind: AgentEventKind::Error {
                message: "unreadable line".into(),
            },
            ..ev(8001, false)
        });
        c.push(&ev(8020, true));
        assert_eq!((c.runs(), c.seconds(false, Utc::now())), (2, 35));
    }
}
