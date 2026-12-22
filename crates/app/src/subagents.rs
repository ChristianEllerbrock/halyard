//! The sub-agents a task's agent has working right now, for its card on the Board.

use crate::panels::tool_view::{self, ToolKind};
use orch_core::model::AgentEventKind;

#[derive(Debug, Clone)]
struct Subagent {
    /// The tool call that started it.
    id: String,
    title: String,
    /// The CLI says when it ends; otherwise it ends with its tool call.
    reported: bool,
}

/// Fed event by event, one per task.
#[derive(Debug, Clone, Default)]
pub struct Subagents {
    working: Vec<Subagent>,
}

impl Subagents {
    pub fn push(&mut self, kind: &AgentEventKind) {
        match kind {
            // The first prompt or a follow-up: a new run, nothing works on from the last one.
            AgentEventKind::UserMessage { .. } => self.working.clear(),
            AgentEventKind::ToolStart { id, name, input } => {
                let info = tool_view::classify(name, input);
                if info.kind == ToolKind::Agent {
                    self.working.push(Subagent {
                        id: id.clone(),
                        title: info.target.unwrap_or_default(),
                        reported: false,
                    });
                }
            }
            AgentEventKind::SubagentStarted { id } => {
                if let Some(s) = self.working.iter_mut().find(|s| s.id == *id) {
                    s.reported = true;
                }
            }
            AgentEventKind::ToolEnd { id, .. } => {
                self.working.retain(|s| s.id != *id || s.reported);
            }
            AgentEventKind::SubagentEnded { id, .. } => self.working.retain(|s| s.id != *id),
            // A sub-agent may start its own.
            AgentEventKind::Subagent { event, .. } => self.push(event),
            _ => {}
        }
    }

    /// What each one is for, in the order they started.
    pub fn working(&self) -> Vec<&str> {
        self.working.iter().map(|s| s.title.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn start(id: &str, title: &str) -> AgentEventKind {
        AgentEventKind::ToolStart {
            id: id.into(),
            name: "Agent".into(),
            input: json!({"description": title}),
        }
    }

    fn call_ends(id: &str) -> AgentEventKind {
        AgentEventKind::ToolEnd {
            id: id.into(),
            name: None,
            output: None,
            is_error: false,
        }
    }

    fn started(id: &str) -> AgentEventKind {
        AgentEventKind::SubagentStarted { id: id.into() }
    }

    fn ended(id: &str) -> AgentEventKind {
        AgentEventKind::SubagentEnded {
            id: id.into(),
            success: true,
            text: None,
        }
    }

    fn after(events: &[AgentEventKind]) -> Subagents {
        let mut s = Subagents::default();
        events.iter().for_each(|e| s.push(e));
        s
    }

    #[test]
    fn one_ends_with_its_call() {
        let s = after(&[start("a", "Look"), start("b", "Check"), call_ends("a")]);
        assert_eq!(s.working(), ["Check"]);
    }

    #[test]
    fn one_in_the_background_works_on_after_its_call() {
        let mut s = after(&[start("a", "Look"), started("a"), call_ends("a")]);
        assert_eq!(s.working(), ["Look"]);
        s.push(&ended("a"));
        assert!(s.working().is_empty());
    }

    #[test]
    fn other_tools_and_a_new_run_do_not_count() {
        let tool = AgentEventKind::ToolStart {
            id: "t".into(),
            name: "Bash".into(),
            input: json!({"command": "ls"}),
        };
        let mut s = after(&[tool, start("a", "Look")]);
        assert_eq!(s.working(), ["Look"]);
        s.push(&AgentEventKind::UserMessage { text: "go".into() });
        assert!(s.working().is_empty());
    }

    #[test]
    fn a_nested_one_counts_too() {
        let nested = AgentEventKind::Subagent {
            id: "a".into(),
            event: Box::new(start("b", "Deeper")),
        };
        assert_eq!(
            after(&[start("a", "Look"), nested]).working(),
            ["Look", "Deeper"]
        );
    }
}
