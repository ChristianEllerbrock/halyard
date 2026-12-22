//! Adapter for the GitHub Copilot CLI (`copilot`).

use crate::{AgentAdapter, CommandSpec, RunRequest, StreamParser};
use orch_core::model::{AgentEventKind, AgentSpec};
use serde_json::Value;

pub struct CopilotAdapter {
    spec: AgentSpec,
}

impl CopilotAdapter {
    pub fn new(spec: AgentSpec) -> Self {
        Self { spec }
    }

    fn build(&self, req: &RunRequest, headless: bool) -> CommandSpec {
        // Copilot has no option for extra instructions: they go before the prompt.
        let prompt = match &req.system_prompt {
            Some(sp) if req.prompt.is_empty() => sp.clone(),
            Some(sp) => format!("{sp}\n\n{}", req.prompt),
            None => req.prompt.clone(),
        };
        let mut args: Vec<String> = Vec::new();
        if headless {
            args.extend(["-p".into(), prompt]);
            args.extend(["--output-format".into(), "json".into()]);
        } else if !prompt.is_empty() {
            args.extend(["-i".into(), prompt]);
        }
        args.extend(crate::dir_args(req));
        if headless {
            // Nobody can answer its question form.
            args.push("--no-ask-user".into());
        }
        if self.spec.auto_approve {
            args.push("--allow-all".into());
        }
        if let Some(id) = &req.resume_session {
            // The value is optional, so it must be attached.
            args.push(format!("--resume={id}"));
        }
        if let Some(path) = &req.mcp_config {
            args.extend([
                "--additional-mcp-config".into(),
                format!("@{}", path.to_string_lossy()),
            ]);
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

impl AgentAdapter for CopilotAdapter {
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
        Box::new(CopilotParser::default())
    }
}

/// Copilot prints one event per line: `{"type": "assistant.message", "data": {...}}`, and a
/// final `{"type": "result", "sessionId": ..., "exitCode": ...}` without `data`.
#[derive(Default)]
pub struct CopilotParser {
    /// From `session.start`; reported once the model is known.
    session: Option<String>,
    reported: bool,
    /// The main agent's last message: the run's result.
    last_text: Option<String>,
    output_tokens: Option<u64>,
    /// The message of the last `session.error`.
    error: Option<String>,
    /// The sub-agents by their id, with the call that started each.
    subagents: std::collections::HashMap<String, String>,
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

impl CopilotParser {
    /// The session event, if it is due.
    fn report(&mut self, model: Option<String>) -> Option<AgentEventKind> {
        if self.reported {
            return None;
        }
        let session_id = self.session.clone()?;
        self.reported = true;
        Some(AgentEventKind::SessionStarted { session_id, model })
    }
}

impl StreamParser for CopilotParser {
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
        let data = v.get("data").unwrap_or(&Value::Null);
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        let agent = str_of(&v, "agentId");
        let call = || str_of(data, "toolCallId").unwrap_or_default();
        match ty {
            "subagent.started" => {
                if let Some(agent) = agent {
                    self.subagents.insert(agent, call());
                }
                return vec![AgentEventKind::SubagentStarted { id: call() }];
            }
            "subagent.completed" | "subagent.failed" => {
                return vec![AgentEventKind::SubagentEnded {
                    id: call(),
                    success: ty == "subagent.completed",
                    text: str_of(data, "error"),
                }];
            }
            _ => {}
        }
        // What a sub-agent does names it, or the call that started it.
        let parent = str_of(data, "parentToolCallId")
            .or_else(|| self.subagents.get(agent.as_deref()?).cloned());
        let main = agent.is_none() && parent.is_none();
        let mut out = Vec::new();
        match ty {
            "session.model_change" if !main => {}
            "session.start" => self.session = str_of(data, "sessionId"),
            // The session we asked for: nothing new to report.
            "session.resume" => self.reported = true,
            "session.model_change" => out.extend(self.report(str_of(data, "newModel"))),
            "assistant.message" => {
                if main {
                    out.extend(self.report(str_of(data, "model")));
                }
                if let Some(text) = str_of(data, "reasoningText").filter(|t| !t.trim().is_empty()) {
                    out.push(AgentEventKind::Thinking { text, delta: false });
                }
                if let Some(text) = str_of(data, "content").filter(|t| !t.trim().is_empty()) {
                    if main {
                        self.last_text = Some(text.clone());
                    }
                    out.push(AgentEventKind::Text { text, delta: false });
                }
                if let Some(n) = data.get("outputTokens").and_then(Value::as_u64) {
                    *self.output_tokens.get_or_insert(0) += n;
                }
            }
            "tool.execution_start" => out.push(AgentEventKind::ToolStart {
                id: str_of(data, "toolCallId").unwrap_or_default(),
                name: str_of(data, "toolName").unwrap_or_default(),
                input: data.get("arguments").cloned().unwrap_or(Value::Null),
            }),
            "tool.execution_complete" => {
                let ok = data.get("success").and_then(Value::as_bool).unwrap_or(true);
                let text = |p: &str| data.pointer(p).and_then(Value::as_str).map(str::to_string);
                out.push(AgentEventKind::ToolEnd {
                    id: str_of(data, "toolCallId").unwrap_or_default(),
                    name: None,
                    output: text("/result/content").or_else(|| text("/error/message")),
                    is_error: !ok,
                });
            }
            "session.error" => {
                let message = str_of(data, "message").unwrap_or_else(|| "unknown error".into());
                self.error = Some(message.clone());
                out.push(AgentEventKind::Error { message });
            }
            "result" => {
                self.session = str_of(&v, "sessionId").or(self.session.take());
                out.extend(self.report(None));
                let success = v.get("exitCode").and_then(Value::as_i64) == Some(0);
                let text = if success {
                    self.last_text.take()
                } else {
                    self.error.take().or(self.last_text.take())
                };
                out.push(AgentEventKind::Result {
                    success,
                    text,
                    // It counts premium requests and credits, not dollars.
                    cost_usd: None,
                    input_tokens: None,
                    output_tokens: self.output_tokens,
                });
            }
            _ => {}
        }
        match parent {
            Some(id) => crate::of_subagent(&id, out),
            None => out,
        }
    }
}
