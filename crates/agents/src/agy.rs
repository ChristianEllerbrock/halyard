//! Adapter for the `agy` CLI.

use crate::{AgentAdapter, CommandSpec, RunRequest, StreamParser};
use orch_core::model::{AgentEventKind, AgentSpec};
use serde_json::Value;
use std::collections::HashSet;

pub struct AgyAdapter {
    spec: AgentSpec,
}

impl AgyAdapter {
    pub fn new(spec: AgentSpec) -> Self {
        Self { spec }
    }

    fn build(&self, req: &RunRequest, headless: bool) -> CommandSpec {
        let prompt = match &req.system_prompt {
            Some(sp) => format!("{sp}\n\n{}", req.prompt),
            None => req.prompt.clone(),
        };
        let mut args: Vec<String> = Vec::new();
        if headless {
            args.extend(["-p".into(), prompt]);
            args.extend(["--output-format".into(), "stream-json".into()]);
        } else if !prompt.is_empty() {
            args.extend(["-i".into(), prompt]);
        }
        args.extend(crate::dir_args(req));
        if self.spec.auto_approve {
            args.push("--dangerously-skip-permissions".into());
        }
        if let Some(id) = &req.resume_session {
            args.extend(["--conversation".into(), id.clone()]);
        }
        args.extend(self.spec.extra_args.iter().cloned());
        args.extend(crate::model_args(req));
        CommandSpec {
            program: self.spec.command.clone(),
            args,
            env: Vec::new(),
            cwd: req.cwd.clone(),
        }
    }
}

impl AgentAdapter for AgyAdapter {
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
        Box::new(AgyParser::default())
    }
    /// `agy acp`. The prompt, session and model go over the protocol; `extra_args` are for
    /// the print-mode command line and are left out.
    fn acp_command(&self, req: &RunRequest) -> Option<CommandSpec> {
        let mut args = vec!["acp".to_string()];
        args.extend(crate::dir_args(req));
        if self.spec.auto_approve {
            args.push("--dangerously-skip-permissions".into());
        }
        Some(CommandSpec {
            program: self.spec.command.clone(),
            args,
            env: Vec::new(),
            cwd: req.cwd.clone(),
        })
    }
}

#[derive(Default)]
pub struct AgyParser {
    started: HashSet<String>,
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

impl StreamParser for AgyParser {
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
        let name = v.get("event").and_then(Value::as_str).unwrap_or("");
        let body = v.get(name).unwrap_or(&Value::Null);
        let mut out = Vec::new();
        match name {
            "init" => {
                if let Some(session_id) = str_of(&v, "conversation_id") {
                    out.push(AgentEventKind::SessionStarted {
                        session_id,
                        model: None,
                    });
                }
            }
            "step_update" => {
                let step_type = body.get("step_type").and_then(Value::as_str).unwrap_or("");
                let state = body.get("state").and_then(Value::as_str).unwrap_or("");
                match step_type {
                    "agent_response" => {
                        if let Some(text) = str_of(body, "text_delta") {
                            out.push(AgentEventKind::Text { text, delta: true });
                        }
                    }
                    // Only their start is reported; they run on in the background.
                    "subagent" => {
                        let idx = body.get("step_index").and_then(Value::as_i64).unwrap_or(0);
                        let agents = body.pointer("/subagent_info/subagents");
                        let agents = agents.and_then(Value::as_array);
                        for (n, a) in agents.into_iter().flatten().enumerate() {
                            let id = format!("step-{idx}-{n}");
                            if self.started.insert(id.clone()) {
                                out.push(AgentEventKind::ToolStart {
                                    id: id.clone(),
                                    name: str_of(body, "tool_name").unwrap_or_default(),
                                    input: serde_json::json!({
                                        "description": a.get("role"),
                                        "subagent_type": a.get("type_name"),
                                        "prompt": a.get("initial_prompt"),
                                    }),
                                });
                            }
                            if state != "ACTIVE" {
                                out.push(AgentEventKind::ToolEnd {
                                    id,
                                    name: None,
                                    output: None,
                                    is_error: state != "DONE",
                                });
                            }
                        }
                    }
                    "tool" => {
                        let idx = body.get("step_index").and_then(Value::as_i64).unwrap_or(0);
                        let id = format!("step-{idx}");
                        let tool = str_of(body, "tool_name").unwrap_or_default();
                        if state == "ACTIVE" {
                            if self.started.insert(id.clone()) {
                                out.push(AgentEventKind::ToolStart {
                                    id,
                                    name: tool,
                                    input: body
                                        .pointer("/tool_info/parameters")
                                        .cloned()
                                        .unwrap_or(Value::Null),
                                });
                            }
                        } else {
                            out.push(AgentEventKind::ToolEnd {
                                id,
                                name: Some(tool),
                                output: None,
                                is_error: state != "DONE",
                            });
                        }
                    }
                    _ => {}
                }
            }
            "result" => {
                out.push(AgentEventKind::Result {
                    success: body.get("status").and_then(Value::as_str) == Some("SUCCESS"),
                    text: str_of(body, "response"),
                    cost_usd: None,
                    input_tokens: body.pointer("/usage/input_tokens").and_then(Value::as_u64),
                    output_tokens: {
                        let out = body.pointer("/usage/output_tokens").and_then(Value::as_u64);
                        let thinking = body
                            .pointer("/usage/thinking_tokens")
                            .and_then(Value::as_u64);
                        match (out, thinking) {
                            (None, None) => None,
                            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
                        }
                    },
                });
            }
            "error" => {
                let msg = ["message", "error", "msg"]
                    .iter()
                    .find_map(|k| str_of(body, k).or_else(|| str_of(&v, k)))
                    .or_else(|| body.as_str().map(str::to_string))
                    .unwrap_or_else(|| "unknown error".to_string());
                out.push(AgentEventKind::Error { message: msg });
            }
            _ => {}
        }
        out
    }
}
