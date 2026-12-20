//! Agent Client Protocol (ACP): drive a CLI's ACP server (`agy acp`) over stdio.
//!
//! ACP is JSON-RPC 2.0, one message per line. We are the client: `initialize`, then
//! `session/new` (or `session/load` to continue a session), then one `session/prompt` per run.
//! While a prompt runs the agent streams `session/update` notifications (message and thought
//! chunks, tool calls) and may ask us `session/request_permission`. The prompt's response
//! ends the turn with a `stopReason` and, from agy, token usage.
//!
//! We offer no client capabilities (no file system, no terminal): the agent works in the
//! task's worktree on its own, as it does headless.

use orch_core::model::AgentEventKind;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u64 = 1;

/// How a turn ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub session_id: String,
    /// `end_turn` and `max_tokens` count as success; `refusal`, `cancelled` and the rest not.
    pub success: bool,
    pub stop_reason: String,
    /// The assistant's text after its last tool call.
    pub text: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// What to run in the session.
#[derive(Debug, Clone)]
pub struct Prompt<'a> {
    pub cwd: &'a Path,
    pub text: &'a str,
    /// Continue this session (`session/load`) instead of starting one.
    pub resume: Option<&'a str>,
    /// `session/set_model` before the prompt.
    pub model: Option<&'a str>,
    /// Answer permission requests with "allow"; otherwise with "reject".
    pub auto_approve: bool,
}

/// Run one prompt over an ACP connection, reporting events to `emit`. Returns when the
/// prompt's response arrives, or with an error when the connection fails.
pub async fn run<R, W>(
    reader: R,
    mut writer: W,
    prompt: Prompt<'_>,
    mut emit: impl FnMut(AgentEventKind),
) -> Result<Turn, String>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut conn = Conn {
        lines: reader.lines(),
        next_id: 0,
        mapper: Mapper::default(),
    };
    let ignore = |_: AgentEventKind| {};

    conn.call(
        &mut writer,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false
            },
            "clientInfo": { "name": "halyard", "version": env!("CARGO_PKG_VERSION") }
        }),
        prompt.auto_approve,
        &mut { ignore },
    )
    .await?;

    let cwd = prompt.cwd.display().to_string();
    let (session_id, model) = match prompt.resume {
        Some(id) => {
            // The agent replays the session's history as updates: already recorded, skip them.
            let r = conn
                .call(
                    &mut writer,
                    "session/load",
                    json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] }),
                    prompt.auto_approve,
                    &mut { ignore },
                )
                .await?;
            (id.to_string(), current_model(&r))
        }
        None => {
            let r = conn
                .call(
                    &mut writer,
                    "session/new",
                    json!({ "cwd": cwd, "mcpServers": [] }),
                    prompt.auto_approve,
                    &mut { ignore },
                )
                .await?;
            let id = r
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or("session/new returned no sessionId")?
                .to_string();
            (id, current_model(&r))
        }
    };

    let mut model = model;
    if let Some(m) = prompt.model {
        match conn
            .call(
                &mut writer,
                "session/set_model",
                json!({ "sessionId": session_id, "modelId": m }),
                prompt.auto_approve,
                &mut { ignore },
            )
            .await
        {
            Ok(_) => model = Some(m.to_string()),
            Err(e) => emit(AgentEventKind::Error {
                message: format!("could not switch to model {m}: {e}"),
            }),
        }
    }
    emit(AgentEventKind::SessionStarted {
        session_id: session_id.clone(),
        model,
    });

    let r = conn
        .call(
            &mut writer,
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": prompt.text }]
            }),
            prompt.auto_approve,
            &mut emit,
        )
        .await?;
    let stop_reason = r
        .get("stopReason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn")
        .to_string();
    let usage = |k: &str| r.pointer(&format!("/usage/{k}")).and_then(Value::as_u64);
    let output_tokens = match (usage("outputTokens"), usage("thoughtTokens")) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
    };
    Ok(Turn {
        session_id,
        success: matches!(stop_reason.as_str(), "end_turn" | "max_tokens"),
        stop_reason,
        text: conn.mapper.final_text(),
        input_tokens: usage("inputTokens"),
        output_tokens,
    })
}

/// The `session/cancel` notification, to send before stopping the agent.
pub fn cancel_message(session_id: &str) -> String {
    json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session_id } })
        .to_string()
}

fn current_model(session: &Value) -> Option<String> {
    session
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .map(str::to_string)
}

struct Conn<R> {
    lines: tokio::io::Lines<R>,
    next_id: u64,
    mapper: Mapper,
}

impl<R: AsyncBufRead + Unpin> Conn<R> {
    /// Send a request and read until its response, handling what comes in between.
    async fn call<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut W,
        method: &str,
        params: Value,
        auto_approve: bool,
        emit: &mut impl FnMut(AgentEventKind),
    ) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        send(writer, &msg).await?;
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|e| format!("reading from the agent failed: {e}"))?
                .ok_or_else(|| format!("the agent closed the connection during {method}"))?;
            let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                continue; // not protocol output (a stray log line)
            };
            match (msg.get("id"), msg.get("method").and_then(Value::as_str)) {
                // A request from the agent.
                (Some(req_id), Some(m)) => {
                    let reply = answer(m, msg.get("params").unwrap_or(&Value::Null), auto_approve);
                    if let Some(note) = &reply.note {
                        emit(note.clone());
                    }
                    let mut out = json!({ "jsonrpc": "2.0", "id": req_id });
                    match reply.result {
                        Ok(v) => out["result"] = v,
                        Err((code, message)) => {
                            out["error"] = json!({ "code": code, "message": message })
                        }
                    }
                    send(writer, &out).await?;
                }
                // A notification.
                (None, Some("session/update")) => {
                    if let Some(u) = msg.pointer("/params/update") {
                        for ev in self.mapper.map(u) {
                            emit(ev);
                        }
                    }
                }
                (None, Some(_)) => {}
                // A response: ours, matched by id (agents may echo it as a string).
                (Some(rid), None) if same_id(rid, id) => {
                    if let Some(err) = msg.get("error") {
                        let text = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error");
                        return Err(format!("{method} failed: {text}"));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
                _ => {}
            }
        }
    }
}

fn same_id(v: &Value, id: u64) -> bool {
    v.as_u64() == Some(id) || v.as_str() == Some(id.to_string().as_str())
}

async fn send<W: AsyncWrite + Unpin>(writer: &mut W, msg: &Value) -> Result<(), String> {
    let mut line = msg.to_string();
    line.push('\n');
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("writing to the agent failed: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("writing to the agent failed: {e}"))
}

struct Reply {
    result: Result<Value, (i64, String)>,
    /// Shown in the task's thread (a refused permission).
    note: Option<AgentEventKind>,
}

/// Our answer to a request from the agent.
fn answer(method: &str, params: &Value, auto_approve: bool) -> Reply {
    if method != "session/request_permission" {
        return Reply {
            result: Err((-32601, format!("{method} is not supported by Halyard"))),
            note: None,
        };
    }
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let pick = |prefix: &str| {
        options.iter().find_map(|o| {
            let kind = o.get("kind").and_then(Value::as_str).unwrap_or("");
            kind.starts_with(prefix)
                .then(|| o.get("optionId").and_then(Value::as_str))
                .flatten()
        })
    };
    let title = params
        .pointer("/toolCall/title")
        .and_then(Value::as_str)
        .unwrap_or("a tool call");
    let (choice, note) = if auto_approve {
        (pick("allow_once").or_else(|| pick("allow")), None)
    } else {
        (
            pick("reject_once").or_else(|| pick("reject")),
            Some(AgentEventKind::Error {
                message: format!(
                    "Refused permission for {title}: this agent is not set to auto-approve"
                ),
            }),
        )
    };
    let outcome = match choice {
        Some(id) => json!({ "outcome": "selected", "optionId": id }),
        None => json!({ "outcome": "cancelled" }),
    };
    Reply {
        result: Ok(json!({ "outcome": outcome })),
        note,
    }
}

/// Turns `session/update` payloads into events. Stateful, one per run.
#[derive(Default)]
pub struct Mapper {
    /// The kind and message id of the last text chunk, so the next chunk of the same
    /// message is a delta.
    last_chunk: Option<(&'static str, String)>,
    /// Assistant text since the last tool call.
    text_since_tool: String,
    /// Tool names by call id (updates may omit them).
    tools: HashMap<String, String>,
}

impl Mapper {
    pub fn map(&mut self, u: &Value) -> Vec<AgentEventKind> {
        let kind = u.get("sessionUpdate").and_then(Value::as_str).unwrap_or("");
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let Some(text) = u.pointer("/content/text").and_then(Value::as_str) else {
                    return vec![];
                };
                let which = if kind == "agent_message_chunk" {
                    "message"
                } else {
                    "thought"
                };
                let msg_id = u
                    .get("messageId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let delta = self.last_chunk.as_ref() == Some(&(which, msg_id.clone()));
                self.last_chunk = Some((which, msg_id));
                let text = text.to_string();
                if which == "message" {
                    self.text_since_tool.push_str(&text);
                    vec![AgentEventKind::Text { text, delta }]
                } else {
                    vec![AgentEventKind::Thinking { text, delta }]
                }
            }
            "tool_call" | "tool_call_update" => {
                self.last_chunk = None;
                let Some(id) = u.get("toolCallId").and_then(Value::as_str) else {
                    return vec![];
                };
                let status = u.get("status").and_then(Value::as_str).unwrap_or("");
                let mut out = Vec::new();
                if !self.tools.contains_key(id) {
                    let name = ["name", "title", "kind"]
                        .iter()
                        .find_map(|k| u.get(*k).and_then(Value::as_str))
                        .unwrap_or("tool")
                        .to_string();
                    self.tools.insert(id.to_string(), name.clone());
                    self.text_since_tool.clear();
                    out.push(AgentEventKind::ToolStart {
                        id: id.to_string(),
                        name,
                        input: u
                            .get("rawInput")
                            .or_else(|| u.get("args"))
                            .cloned()
                            .unwrap_or(Value::Null),
                    });
                }
                if matches!(status, "completed" | "failed") {
                    out.push(AgentEventKind::ToolEnd {
                        id: id.to_string(),
                        name: self.tools.get(id).cloned(),
                        output: tool_output(u),
                        is_error: status == "failed",
                    });
                }
                out
            }
            _ => vec![],
        }
    }

    fn final_text(&self) -> Option<String> {
        let t = self.text_since_tool.trim();
        (!t.is_empty()).then(|| t.to_string())
    }
}

/// A finished tool call's output: its text content blocks, or its raw output.
fn tool_output(u: &Value) -> Option<String> {
    let texts: Vec<&str> = u
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| {
                    b.pointer("/content/text")
                        .or_else(|| b.get("text"))
                        .and_then(Value::as_str)
                })
                .collect()
        })
        .unwrap_or_default();
    if !texts.is_empty() {
        return Some(texts.join("\n"));
    }
    match u.get("rawOutput") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(v) => Some(v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{BufReader, duplex};

    fn chunk(kind: &str, msg: &str, text: &str) -> Value {
        json!({ "sessionUpdate": kind, "messageId": msg, "content": { "type": "text", "text": text } })
    }

    #[test]
    fn chunks_of_one_message_are_deltas() {
        let mut m = Mapper::default();
        assert_eq!(
            m.map(&chunk("agent_thought_chunk", "a", "Hmm")),
            [AgentEventKind::Thinking {
                text: "Hmm".into(),
                delta: false
            }]
        );
        assert_eq!(
            m.map(&chunk("agent_message_chunk", "b", "Hel")),
            [AgentEventKind::Text {
                text: "Hel".into(),
                delta: false
            }]
        );
        assert_eq!(
            m.map(&chunk("agent_message_chunk", "b", "lo")),
            [AgentEventKind::Text {
                text: "lo".into(),
                delta: true
            }]
        );
        assert_eq!(m.final_text().as_deref(), Some("Hello"));
    }

    #[test]
    fn a_tool_call_starts_once_and_ends_when_completed() {
        let mut m = Mapper::default();
        m.map(&chunk("agent_message_chunk", "a", "Let me write it."));
        let start = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "name": "write_file",
            "rawInput": { "Path": "a.txt" }, "status": "in_progress" });
        let ev = m.map(&start);
        assert!(
            matches!(&ev[..], [AgentEventKind::ToolStart { id, name, .. }] if id == "t1" && name == "write_file")
        );
        // Text before a tool call is not the final answer.
        assert_eq!(m.final_text(), None);
        let pending =
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "pending" });
        assert!(m.map(&pending).is_empty());
        let done = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }] });
        assert_eq!(
            m.map(&done),
            [AgentEventKind::ToolEnd {
                id: "t1".into(),
                name: Some("write_file".into()),
                output: Some("ok".into()),
                is_error: false
            }]
        );
    }

    #[test]
    fn permission_follows_auto_approve() {
        let params = json!({ "toolCall": { "title": "Edit a.txt" }, "options": [
            { "optionId": "yes", "kind": "allow_once" },
            { "optionId": "always", "kind": "allow_always" },
            { "optionId": "no", "kind": "reject_once" } ] });
        let r = answer("session/request_permission", &params, true);
        assert_eq!(r.result.unwrap()["outcome"]["optionId"], "yes");
        assert!(r.note.is_none());
        let r = answer("session/request_permission", &params, false);
        assert_eq!(r.result.unwrap()["outcome"]["optionId"], "no");
        assert!(matches!(r.note, Some(AgentEventKind::Error { .. })));
        assert!(
            answer("fs/read_text_file", &json!({}), true)
                .result
                .is_err()
        );
    }

    /// A fake agent on the other end of a pipe: answers the handshake, streams a turn with a
    /// permission request (its id a string, as agy sends it) and ends the turn.
    async fn fake_agent(stream: tokio::io::DuplexStream, expect_model: Option<&str>) -> Vec<Value> {
        let (r, mut w) = tokio::io::split(stream);
        let mut lines = BufReader::new(r).lines();
        let mut seen = Vec::new();
        let write = async |w: &mut tokio::io::WriteHalf<_>, v: Value| {
            w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        };
        while let Some(line) = lines.next_line().await.unwrap() {
            let msg: Value = serde_json::from_str(&line).unwrap();
            seen.push(msg.clone());
            let id = msg["id"].clone();
            match msg["method"].as_str() {
                Some("initialize") => {
                    write(
                        &mut w,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 1 } }),
                    )
                    .await
                }
                Some("session/new") => {
                    write(
                        &mut w,
                        json!({ "jsonrpc": "2.0", "id": id,
                    "result": { "sessionId": "s1", "models": { "currentModelId": "m-default" } } }),
                    )
                    .await
                }
                Some("session/set_model") => {
                    assert_eq!(msg["params"]["modelId"].as_str(), expect_model);
                    write(&mut w, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await
                }
                Some("session/prompt") => {
                    write(&mut w, json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1",
                        "update": { "sessionUpdate": "tool_call", "toolCallId": "t1", "name": "write_file", "status": "pending" } } })).await;
                    write(&mut w, json!({ "jsonrpc": "2.0", "id": "7", "method": "session/request_permission",
                        "params": { "sessionId": "s1", "options": [{ "optionId": "allow", "kind": "allow_once" }] } })).await;
                    // Wait for the permission answer before going on.
                    let reply: Value =
                        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                    assert_eq!(reply["id"], "7");
                    assert_eq!(reply["result"]["outcome"]["optionId"], "allow");
                    seen.push(reply);
                    write(&mut w, json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1",
                        "update": { "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" } } })).await;
                    write(&mut w, json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1",
                        "update": chunk("agent_message_chunk", "m", "done") } })).await;
                    write(
                        &mut w,
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "end_turn",
                        "usage": { "inputTokens": 100, "outputTokens": 7, "thoughtTokens": 3 } } }),
                    )
                    .await;
                    break;
                }
                _ => panic!("unexpected {msg}"),
            }
        }
        seen
    }

    #[tokio::test]
    async fn runs_a_turn_against_a_fake_agent() {
        let (ours, theirs) = duplex(64 * 1024);
        let agent = tokio::spawn(fake_agent(theirs, Some("m-fast")));
        let (r, w) = tokio::io::split(ours);
        let mut events = Vec::new();
        let turn = run(
            BufReader::new(r),
            w,
            Prompt {
                cwd: Path::new("/work"),
                text: "write it",
                resume: None,
                model: Some("m-fast"),
                auto_approve: true,
            },
            |e| events.push(e),
        )
        .await
        .unwrap();
        assert_eq!(
            turn,
            Turn {
                session_id: "s1".into(),
                success: true,
                stop_reason: "end_turn".into(),
                text: Some("done".into()),
                input_tokens: Some(100),
                output_tokens: Some(10),
            }
        );
        assert_eq!(
            events[0],
            AgentEventKind::SessionStarted {
                session_id: "s1".into(),
                model: Some("m-fast".into())
            }
        );
        assert!(matches!(events[1], AgentEventKind::ToolStart { .. }));
        assert!(matches!(
            events[2],
            AgentEventKind::ToolEnd {
                is_error: false,
                ..
            }
        ));
        assert_eq!(
            events[3],
            AgentEventKind::Text {
                text: "done".into(),
                delta: false
            }
        );

        let seen = agent.await.unwrap();
        assert_eq!(seen[1]["params"]["cwd"], "/work");
        assert_eq!(seen[3]["params"]["prompt"][0]["text"], "write it");
    }
}
