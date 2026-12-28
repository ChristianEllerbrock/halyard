//! How far a task's agent says it is: "step 3 of 6". Agents write a line such as
//! `Step 3/6: Run the tests` when they begin a step (`orch_runtime::STEP_RULES` asks them
//! to); those with a plan tool may keep a list there instead. The latest word counts.

use crate::panels::tool_view;
use orch_core::model::AgentEventKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// The step being worked on, from 1.
    pub step: usize,
    pub total: usize,
    /// Finished steps.
    pub done: usize,
    pub title: String,
}

impl Progress {
    /// "Step 3 of 6 · Run the tests".
    pub fn line(&self) -> String {
        let mut line = format!("Step {} of {}", self.step, self.total);
        if !self.title.is_empty() {
            line.push_str(&format!(" \u{b7} {}", self.title));
        }
        line
    }
}

/// Fed event by event, one per task.
#[derive(Debug, Clone, Default)]
pub struct Steps {
    now: Option<Progress>,
    /// The line being written, for agents whose text comes in pieces.
    line: String,
}

impl Steps {
    pub fn push(&mut self, kind: &AgentEventKind) {
        match kind {
            // The first prompt or a follow-up: new work, new steps.
            AgentEventKind::UserMessage { .. } => *self = Self::default(),
            AgentEventKind::Text { text, delta } => {
                if !delta {
                    self.line.clear();
                }
                self.line.push_str(text);
                if let Some(p) = self.line.lines().rev().find_map(parse_line) {
                    self.now = Some(p);
                }
                // Only the last line can still grow.
                if let Some(end) = self.line.rfind('\n') {
                    self.line.drain(..=end);
                }
            }
            AgentEventKind::ToolStart { name, input, .. } => {
                self.line.clear();
                if tool_view::is_plan(name)
                    && let Some(p) = from_list(&tool_view::classify(name, input).steps)
                {
                    self.now = Some(p);
                }
            }
            _ => {}
        }
    }

    pub fn now(&self) -> Option<&Progress> {
        self.now.as_ref()
    }
}

/// `Step 3/6: Run the tests`, also in bold, as a heading or with "of".
pub fn parse_line(line: &str) -> Option<Progress> {
    let marks = |c: char| c.is_whitespace() || matches!(c, '*' | '#' | '_' | '`' | '>');
    let line = line.trim_matches(marks);
    let rest = line
        .get(..5)
        .filter(|s| s.eq_ignore_ascii_case("step "))
        .map(|_| line[5..].trim_start())?;
    let (step, rest) = number(rest)?;
    let rest = rest.trim_start();
    let rest = rest
        .strip_prefix('/')
        .or_else(|| rest.strip_prefix("of "))?;
    let (total, rest) = number(rest.trim_start())?;
    // "Step 1/2 is done" is a sentence, not the start of a step.
    let rest = rest.trim_start_matches(marks);
    if !(rest.is_empty() || rest.starts_with([':', '-', '.', '–', '—'])) {
        return None;
    }
    if step == 0 || step > total || total > 99 {
        return None;
    }
    let title = rest
        .trim_start_matches(|c| marks(c) || matches!(c, ':' | '-' | '.' | '–' | '—'))
        .to_string();
    Some(Progress {
        step,
        total,
        done: step - 1,
        title,
    })
}

fn number(s: &str) -> Option<(usize, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    Some((s[..end].parse().ok()?, &s[end..]))
}

pub fn is_done(status: &str) -> bool {
    matches!(status, "completed" | "done")
}

pub fn is_active(status: &str) -> bool {
    matches!(status, "in_progress" | "active")
}

/// From a plan's (title, status) list.
fn from_list(steps: &[(String, String)]) -> Option<Progress> {
    let total = steps.len();
    let done = steps.iter().filter(|(_, s)| is_done(s)).count();
    // The one in progress, else the next one, else (all done) the last one.
    let at = steps
        .iter()
        .position(|(_, s)| is_active(s))
        .or_else(|| steps.iter().position(|(_, s)| !is_done(s)))
        .or(total.checked_sub(1))?;
    Some(Progress {
        step: at + 1,
        total,
        done,
        title: steps[at].0.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(text: &str, delta: bool) -> AgentEventKind {
        AgentEventKind::Text {
            text: text.into(),
            delta,
        }
    }

    fn told(steps: &Steps) -> Option<(usize, usize, usize, &str)> {
        steps
            .now()
            .map(|p| (p.step, p.total, p.done, p.title.as_str()))
    }

    #[test]
    fn reads_the_line_that_begins_a_step() {
        let read = |l: &str| parse_line(l).map(|p| (p.step, p.total, p.title));
        let tests = Some((2, 5, "Run the tests".to_string()));
        for line in [
            "Step 2/5: Run the tests",
            "**Step 2/5: Run the tests**",
            "**Step 2/5:** Run the tests",
            "### step 2 of 5 - Run the tests",
        ] {
            assert_eq!(read(line), tests, "{line}");
        }
        assert_eq!(read("Step 3/5"), Some((3, 5, String::new())));
        for line in [
            "Step 1/2 is done",
            "Step 6/5: Too far",
            "Step 0/5: Before",
            "Step 2: Run the tests",
            "The next is Step 2/5: Run",
            "Step 2/99999999999999999999999: Many",
            "Schritt für",
            "",
        ] {
            assert_eq!(read(line), None, "{line}");
        }
    }

    #[test]
    fn follows_whole_messages_and_pieces() {
        let mut s = Steps::default();
        s.push(&text(
            "Four steps.\n\nStep 1/4: Read\n\nIt is short.",
            false,
        ));
        assert_eq!(told(&s), Some((1, 4, 0, "Read")));
        // Several in one message: the last one.
        s.push(&text("Step 2/4: Change\nDone.\nStep 3/4: Test", false));
        assert_eq!(told(&s), Some((3, 4, 2, "Test")));

        for piece in [
            "Fine.\nSte",
            "p 4/",
            "5: Loo",
            "k",
            " again\n",
            "\nAll good",
        ] {
            s.push(&text(piece, true));
        }
        assert_eq!(told(&s), Some((4, 5, 3, "Look again")));

        s.push(&AgentEventKind::UserMessage {
            text: "Step 1/9: not the agent's".into(),
        });
        assert_eq!(told(&s), None);
    }

    #[test]
    fn follows_a_plan_tool() {
        let mut s = Steps::default();
        let mut plan = |states: [&str; 3]| {
            let titles = ["Read", "Change", "Test"];
            let steps: Vec<_> = titles
                .iter()
                .zip(states)
                .map(|(t, s)| json!({"title": t, "status": s}))
                .collect();
            s.push(&AgentEventKind::ToolStart {
                id: "1".into(),
                name: "update_steps".into(),
                input: json!({ "steps": steps }),
            });
            told(&s).map(|(step, total, done, title)| (step, total, done, title.to_string()))
        };
        let is = |step, done, title: &str| Some((step, 3, done, title.to_string()));
        assert_eq!(plan(["pending"; 3]), is(1, 0, "Read"));
        assert_eq!(plan(["done", "in_progress", "pending"]), is(2, 1, "Change"));
        assert_eq!(
            plan(["completed", "completed", "pending"]),
            is(3, 2, "Test")
        );
        assert_eq!(plan(["done"; 3]), is(3, 3, "Test"));
    }
}
