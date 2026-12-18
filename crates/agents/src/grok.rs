//! Adapter for the `grok` CLI.

use crate::{AgentAdapter, CommandSpec, RunRequest, StreamParser};
use orch_core::model::{AgentEventKind, AgentSpec};

pub struct GrokAdapter {
    spec: AgentSpec,
}

impl GrokAdapter {
    pub fn new(spec: AgentSpec) -> Self {
        Self { spec }
    }
}

impl AgentAdapter for GrokAdapter {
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
        Box::new(GrokParser::default())
    }
}

#[derive(Default)]
pub struct GrokParser {}

impl StreamParser for GrokParser {
    fn parse_line(&mut self, _line: &str) -> Vec<AgentEventKind> {
        todo!()
    }
}
