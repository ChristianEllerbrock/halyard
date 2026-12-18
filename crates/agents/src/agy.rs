//! Adapter for the `agy` CLI.

use crate::{AgentAdapter, CommandSpec, RunRequest, StreamParser};
use orch_core::model::{AgentEventKind, AgentSpec};

pub struct AgyAdapter {
    spec: AgentSpec,
}

impl AgyAdapter {
    pub fn new(spec: AgentSpec) -> Self {
        Self { spec }
    }
}

impl AgentAdapter for AgyAdapter {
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
        Box::new(AgyParser::default())
    }
}

#[derive(Default)]
pub struct AgyParser {}

impl StreamParser for AgyParser {
    fn parse_line(&mut self, _line: &str) -> Vec<AgentEventKind> {
        todo!()
    }
}
