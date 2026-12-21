//! Adapter for the `grok` CLI.

use crate::{AgentAdapter, CommandSpec, RunRequest, StreamParser};
use orch_core::model::{AgentEventKind, AgentSpec};
use serde_json::Value;

pub struct GrokAdapter {
    spec: AgentSpec,
}

impl GrokAdapter {
    pub fn new(spec: AgentSpec) -> Self {
        Self { spec }
    }

    fn build(&self, req: &RunRequest, headless: bool) -> CommandSpec {
        let mut args: Vec<String> = Vec::new();
        if headless {
            args.extend(["-p".into(), req.prompt.clone()]);
            args.extend(["--output-format".into(), "stream-json".into()]);
        }
        args.extend(["--cwd".into(), req.cwd.to_string_lossy().into_owned()]);
        args.extend(crate::dir_args(req));
        if self.spec.auto_approve {
            args.push("--always-approve".into());
        }
        if let Some(id) = &req.resume_session {
            args.extend(["--resume".into(), id.clone()]);
        }
        // Appended to grok's own system prompt (which --system-prompt would replace, losing
        // grok's instructions for its tools).
        if let Some(sp) = &req.system_prompt {
            args.extend(["--rules".into(), sp.clone()]);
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

impl AgentAdapter for GrokAdapter {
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
        Box::new(GrokParser::default())
    }
}

#[derive(Default)]
pub struct GrokParser {
    /// Calls grok announced without a tool name (placeholders); their end is dropped too.
    nameless: std::collections::HashSet<String>,
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn text_items(v: &Value) -> Vec<String> {
    v.pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|i| i.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|i| str_of(i, "text"))
        .collect()
}

impl StreamParser for GrokParser {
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
        let sub = v.get("subtype").and_then(Value::as_str).unwrap_or("");
        let mut out = Vec::new();
        match (ty, sub) {
            ("system", "init") => {
                if let Some(session_id) = str_of(&v, "session_id") {
                    out.push(AgentEventKind::SessionStarted {
                        session_id,
                        model: str_of(&v, "model"),
                    });
                }
            }
            ("user", _) => {
                out.push(AgentEventKind::UserMessage {
                    text: text_items(&v).join("\n"),
                });
            }
            ("thinking", "delta") => {
                if let Some(text) = str_of(&v, "text") {
                    out.push(AgentEventKind::Thinking { text, delta: true });
                }
            }
            ("assistant", _) => {
                for text in text_items(&v) {
                    out.push(AgentEventKind::Text { text, delta: false });
                }
            }
            ("tool_call", "started") => {
                let func = v.pointer("/tool_call/function");
                let input = match func.and_then(|f| f.get("arguments")) {
                    Some(Value::String(s)) => {
                        serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))
                    }
                    Some(other) => other.clone(),
                    None => Value::Null,
                };
                let id = str_of(&v, "call_id").unwrap_or_default();
                let name = func.and_then(|f| str_of(f, "name")).unwrap_or_default();
                if name.is_empty() {
                    self.nameless.insert(id);
                } else {
                    out.push(AgentEventKind::ToolStart { id, name, input });
                }
            }
            ("tool_call", "completed") => {
                let func = v.pointer("/tool_call/function");
                if self
                    .nameless
                    .remove(&str_of(&v, "call_id").unwrap_or_default())
                {
                    return out;
                }
                let result = func.and_then(|f| f.get("result"));
                out.push(AgentEventKind::ToolEnd {
                    id: str_of(&v, "call_id").unwrap_or_default(),
                    name: func.and_then(|f| str_of(f, "name")),
                    output: result.and_then(|r| serde_json::to_string(r).ok()),
                    is_error: result.is_some_and(|r| r.get("error").is_some()),
                });
            }
            ("result", _) => {
                out.push(AgentEventKind::Result {
                    success: !v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                    text: str_of(&v, "result"),
                    cost_usd: None,
                    input_tokens: v.pointer("/usage/inputTokens").and_then(Value::as_u64),
                    output_tokens: {
                        let out = v.pointer("/usage/outputTokens").and_then(Value::as_u64);
                        let reasoning = v.pointer("/usage/reasoningTokens").and_then(Value::as_u64);
                        match (out, reasoning) {
                            (None, None) => None,
                            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
                        }
                    },
                });
            }
            _ => {}
        }
        out
    }
}
