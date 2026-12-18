//! Adapter for the `claude` CLI.

use crate::{AgentAdapter, CommandSpec, RunRequest, StreamParser};
use orch_core::model::{AgentEventKind, AgentSpec};

pub struct ClaudeAdapter {
    spec: AgentSpec,
}

impl ClaudeAdapter {
    pub fn new(spec: AgentSpec) -> Self {
        Self { spec }
    }
}

impl AgentAdapter for ClaudeAdapter {
    fn spec(&self) -> &AgentSpec {
        &self.spec
    }
    fn headless_command(&self, _req: &RunRequest) -> CommandSpec {
        todo!()
    }
    fn interactive_command(&self, _req: &RunRequest) -> CommandSpec {
        todo!()
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        Box::new(ClaudeParser::default())
    }
}

#[derive(Default)]
pub struct ClaudeParser {}

impl StreamParser for ClaudeParser {
    fn parse_line(&mut self, _line: &str) -> Vec<AgentEventKind> {
        todo!()
    }
}
