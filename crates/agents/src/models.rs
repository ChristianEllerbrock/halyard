//! Which models an AI CLI accepts, so a task's model can be checked before it runs.
//!
//! grok and agy print their list (`grok models`, `agy models`); claude has no list command
//! but takes aliases for the latest models or a full model name. copilot has none either, but its
//! ACP server names the models the signed-in account may use.

use orch_core::model::{AgentKind, AgentSpec};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The models one AI accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Models {
    /// Names to offer (aliases or ids).
    pub names: Vec<String>,
    /// Any name with this prefix is accepted too (claude's full model names).
    pub prefix: Option<String>,
    /// The list could not be read; any name is accepted then.
    pub unknown: Option<String>,
}

impl Models {
    /// Whether `model` may be passed to the CLI.
    pub fn accepts(&self, model: &str) -> bool {
        self.unknown.is_some()
            || self.names.iter().any(|n| n == model)
            || self.prefix.as_deref().is_some_and(|p| model.starts_with(p))
    }

    /// For error messages and the orchestrator: the accepted names.
    pub fn describe(&self) -> String {
        let mut s = self.names.join(", ");
        if let Some(p) = &self.prefix {
            s.push_str(&format!(", or a full model name starting with \"{p}\""));
        }
        s
    }
}

/// The models `spec`'s CLI accepts. Runs the CLI's list command (at most 30 seconds).
pub fn list_models(spec: &AgentSpec) -> Models {
    match spec.kind {
        AgentKind::Claude => Models {
            names: ["fable", "opus", "sonnet", "haiku"]
                .map(String::from)
                .to_vec(),
            prefix: Some("claude-".into()),
            unknown: None,
        },
        AgentKind::Grok => from_output(&spec.command, parse_grok),
        AgentKind::Agy => from_output(&spec.command, parse_agy),
        AgentKind::Copilot => copilot_models(&spec.command),
    }
}

fn from_output(command: &str, parse: fn(&str) -> Vec<String>) -> Models {
    let unknown = |why: String| Models {
        names: Vec::new(),
        prefix: None,
        unknown: Some(why),
    };
    match run_models(command) {
        Ok(out) => {
            let names = parse(&out);
            if names.is_empty() {
                unknown(format!("`{command} models` listed no models"))
            } else {
                Models {
                    names,
                    prefix: None,
                    unknown: None,
                }
            }
        }
        Err(e) => unknown(e),
    }
}

/// The models a new session of `copilot --acp` offers. No prompt is sent.
fn copilot_models(command: &str) -> Models {
    let unknown = |why: String| Models {
        names: Vec::new(),
        prefix: None,
        unknown: Some(why),
    };
    let child = Command::new(command)
        .arg("--acp")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return unknown(format!("could not run `{command} --acp`: {e}")),
    };
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let (Some(i), Some(o)) = (stdin, stdout) {
            let _ = tx.send(ask_acp_models(i, BufReader::new(o)));
        }
    });
    let answer = rx.recv_timeout(Duration::from_secs(30));
    let _ = child.kill();
    let _ = child.wait();
    match answer {
        Ok(Ok(names)) if !names.is_empty() => Models {
            names,
            prefix: None,
            unknown: None,
        },
        Ok(Ok(_)) => unknown(format!("`{command} --acp` listed no models")),
        Ok(Err(e)) => unknown(format!("`{command} --acp` failed: {e}")),
        Err(_) => unknown(format!("`{command} --acp` did not answer in time")),
    }
}

/// Open a session over ACP and return the model ids it offers.
fn ask_acp_models(mut to: impl Write, from: impl BufRead) -> Result<Vec<String>, String> {
    let mut lines = from.lines();
    let mut call = |id: u64, method: &str, params: Value| -> Result<Value, String> {
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(to, "{msg}")
            .and_then(|()| to.flush())
            .map_err(|e| e.to_string())?;
        for line in lines.by_ref() {
            let line = line.map_err(|e| e.to_string())?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("id").and_then(Value::as_u64) != Some(id) || v.get("method").is_some() {
                continue;
            }
            if let Some(e) = v.get("error") {
                let text = e.get("message").and_then(Value::as_str);
                return Err(text.unwrap_or("unknown error").to_string());
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
        Err("it closed the connection".into())
    };
    call(
        1,
        "initialize",
        json!({ "protocolVersion": crate::acp::PROTOCOL_VERSION, "clientCapabilities": {} }),
    )?;
    let session = call(
        2,
        "session/new",
        json!({ "cwd": std::env::temp_dir(), "mcpServers": [] }),
    )?;
    let mut names: Vec<String> = Vec::new();
    let models = session.pointer("/models/availableModels");
    for m in models.and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = m.get("modelId").and_then(Value::as_str)
            && !names.iter().any(|n| n == id)
        {
            names.push(id.to_string());
        }
    }
    Ok(names)
}

fn run_models(command: &str) -> Result<String, String> {
    let child = Command::new(command)
        .arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not run `{command} models`: {e}"))?;
    let (tx, rx) = mpsc::channel();
    let id = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(out)) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(Err(e)) => Err(format!("`{command} models` failed: {e}")),
        Err(_) => {
            let _ = Command::new("kill").arg(id.to_string()).status();
            Err(format!("`{command} models` did not answer in time"))
        }
    }
}

/// `grok models`: lines `  - name` or `  * name (default)`; `default` is not a model.
fn parse_grok(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| {
            let l = l.trim();
            let rest = l.strip_prefix("- ").or_else(|| l.strip_prefix("* "))?;
            let name = rest.split_whitespace().next()?;
            (name != "default").then(|| name.to_string())
        })
        .collect()
}

/// `agy models`: lines `id<TAB>Display name`.
fn parse_agy(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| {
            let (id, _) = l.split_once('\t')?;
            let id = id.trim();
            (!id.is_empty() && !id.contains(' ')).then(|| id.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grok_models() {
        let out = "You are logged in.\n\nDefault model: grok-4.7\n\nAvailable models:\n  - default\n  * grok-4.7 (default)\n  - claude-opus-5-5\n";
        assert_eq!(parse_grok(out), ["grok-4.7", "claude-opus-5-5"]);
    }

    #[test]
    fn parses_agy_models() {
        let out = "Fetching available models...\ngemini-helium-high\tGemini Helium (High)\ngemini-4-hydrogen-low\tGemini Hydrogen (Low)\n";
        assert_eq!(
            parse_agy(out),
            ["gemini-helium-high", "gemini-4-hydrogen-low"]
        );
    }

    #[test]
    fn claude_takes_aliases_and_full_names() {
        let m = Models {
            names: vec!["opus".into()],
            prefix: Some("claude-".into()),
            unknown: None,
        };
        assert!(m.accepts("opus"));
        assert!(m.accepts("claude-opus-5-5"));
        assert!(!m.accepts("gpt-6"));
        assert!(!m.accepts("Opus"));
    }

    #[test]
    fn copilot_models_come_from_a_new_acp_session() {
        let answers = concat!(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#,
            "\nnot json\n",
            r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s","models":{"availableModels":[{"modelId":"auto"},{"modelId":"auto"},{"modelId":"gpt-6-luna"}]}}}"#,
        );
        let mut sent = Vec::new();
        let names = ask_acp_models(&mut sent, answers.as_bytes()).unwrap();
        assert_eq!(names, ["auto", "gpt-6-luna"]);
        let sent = String::from_utf8(sent).unwrap();
        assert!(!sent.contains("session/prompt"), "{sent}");

        let signed_out = r#"{"jsonrpc":"2.0","id":1,"error":{"message":"log in first"}}"#;
        let e = ask_acp_models(Vec::new(), signed_out.as_bytes()).unwrap_err();
        assert_eq!(e, "log in first");
    }

    #[test]
    fn an_unreadable_list_accepts_anything() {
        let m = Models {
            names: vec![],
            prefix: None,
            unknown: Some("no".into()),
        };
        assert!(m.accepts("whatever"));
    }
}
