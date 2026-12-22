//! Adapter for the `claude` CLI.

use crate::{AgentAdapter, CommandSpec, RunRequest, StreamParser};
use orch_core::model::{AgentEventKind, AgentSpec};
use serde_json::Value;

pub struct ClaudeAdapter {
    spec: AgentSpec,
}

impl ClaudeAdapter {
    pub fn new(spec: AgentSpec) -> Self {
        Self { spec }
    }

    fn build(&self, req: &RunRequest, headless: bool) -> CommandSpec {
        let mut args: Vec<String> = Vec::new();
        if headless {
            args.extend(["-p".into(), req.prompt.clone()]);
            args.extend([
                "--output-format".into(),
                "stream-json".into(),
                "--verbose".into(),
            ]);
        }
        args.extend(crate::dir_args(req));
        if self.spec.auto_approve {
            args.extend(["--permission-mode".into(), "bypassPermissions".into()]);
        }
        if let Some(id) = &req.resume_session {
            args.extend(["--resume".into(), id.clone()]);
        }
        if let Some(path) = &req.mcp_config {
            args.extend(["--mcp-config".into(), path.to_string_lossy().into_owned()]);
        }
        if let Some(sp) = &req.system_prompt {
            args.extend(["--append-system-prompt".into(), sp.clone()]);
        }
        args.extend(self.spec.extra_args.iter().cloned());
        args.extend(crate::model_args(req));
        if !headless && !req.prompt.is_empty() {
            args.push(req.prompt.clone());
        }
        CommandSpec {
            program: self.spec.command.clone(),
            args,
            env: Vec::new(),
            cwd: req.cwd.clone(),
        }
    }
}

impl AgentAdapter for ClaudeAdapter {
    fn spec(&self) -> &AgentSpec {
        &self.spec
    }
    fn headless_command(&self, req: &RunRequest) -> CommandSpec {
        self.build(req, true)
    }
    fn interactive_command(&self, req: &RunRequest) -> CommandSpec {
        self.build(req, false)
    }
    fn new_parser(&self) -> Box<dyn StreamParser> {
        Box::new(ClaudeParser::default())
    }
}

#[derive(Default)]
pub struct ClaudeParser {
    /// The calls that started a sub-agent; claude reports other background work the same way.
    subagents: std::collections::HashSet<String>,
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn content_to_string(c: Option<&Value>) -> Option<String> {
    match c? {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(|i| i.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

impl StreamParser for ClaudeParser {
    fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind> {
        let line = line.trim();
        if line.is_empty() {
            return vec![];
        }
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return vec![AgentEventKind::Error {
                    message: format!("invalid JSON: {e}"),
                }];
            }
        };
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        let mut out = Vec::new();
        match ty {
            "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => {
                if let Some(session_id) = str_of(&v, "session_id") {
                    out.push(AgentEventKind::SessionStarted {
                        session_id,
                        model: str_of(&v, "model"),
                    });
                }
            }
            "system" => {
                let id = str_of(&v, "tool_use_id").unwrap_or_default();
                match v.get("subtype").and_then(Value::as_str) {
                    Some("task_started")
                        if v.get("task_type").and_then(Value::as_str) == Some("local_agent") =>
                    {
                        self.subagents.insert(id.clone());
                        out.push(AgentEventKind::SubagentStarted { id });
                    }
                    Some("task_notification") if self.subagents.remove(&id) => {
                        out.push(AgentEventKind::SubagentEnded {
                            id,
                            success: v.get("status").and_then(Value::as_str) == Some("completed"),
                            text: str_of(&v, "summary").filter(|t| !t.trim().is_empty()),
                        });
                    }
                    _ => {}
                }
            }
            "assistant" => {
                let items = v.pointer("/message/content").and_then(Value::as_array);
                for item in items.into_iter().flatten() {
                    match item.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = str_of(item, "text") {
                                out.push(AgentEventKind::Text { text, delta: false });
                            }
                        }
                        Some("thinking") => {
                            if let Some(text) = str_of(item, "thinking") {
                                out.push(AgentEventKind::Thinking { text, delta: false });
                            }
                        }
                        Some("tool_use") => {
                            out.push(AgentEventKind::ToolStart {
                                id: str_of(item, "id").unwrap_or_default(),
                                name: str_of(item, "name").unwrap_or_default(),
                                input: item.get("input").cloned().unwrap_or(Value::Null),
                            });
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                let items = v.pointer("/message/content").and_then(Value::as_array);
                for item in items.into_iter().flatten() {
                    if item.get("type").and_then(Value::as_str) == Some("tool_result") {
                        out.push(AgentEventKind::ToolEnd {
                            id: str_of(item, "tool_use_id").unwrap_or_default(),
                            name: None,
                            output: content_to_string(item.get("content")),
                            is_error: item
                                .get("is_error")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        });
                    }
                }
            }
            "result" => {
                let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                out.push(AgentEventKind::Result {
                    success: v.get("subtype").and_then(Value::as_str) == Some("success")
                        && !is_error,
                    text: str_of(&v, "result"),
                    cost_usd: v.get("total_cost_usd").and_then(Value::as_f64),
                    input_tokens: v.pointer("/usage/input_tokens").and_then(Value::as_u64),
                    output_tokens: v.pointer("/usage/output_tokens").and_then(Value::as_u64),
                });
            }
            _ => {}
        }
        // A sub-agent's messages name the call that started it.
        match str_of(&v, "parent_tool_use_id") {
            Some(id) => crate::of_subagent(&id, out),
            None => out,
        }
    }
}
