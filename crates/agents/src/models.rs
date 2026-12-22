//! Which models an AI CLI accepts, so a task's model can be checked before it runs.
//!
//! grok and agy print their list (`grok models`, `agy models`). claude takes aliases for the
//! latest models ("opus") or a full model name; asked over its stream-json input, it says which
//! ones it offers and what it calls them ("Opus 5.6"). copilot has none either, but its
//! ACP server names the models the signed-in account may use.

use orch_core::model::{AgentKind, AgentSpec};
use serde_json::{Value, json};
use std::collections::BTreeMap;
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
    /// What the CLI calls a model, where that differs from its name: "opus" is "Opus 5.6".
    pub labels: BTreeMap<String, String>,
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

    /// `model` as people know it: "Opus 5.6" for "opus", and the name itself where the CLI has
    /// no other.
    pub fn label(&self, model: &str) -> String {
        let known = self.labels.get(model).cloned();
        known
            .or_else(|| claude_name(model))
            .unwrap_or_else(|| model.to_string())
    }

    /// For error messages and the orchestrator: the accepted names.
    pub fn describe(&self) -> String {
        let name = |n: &String| match self.labels.get(n) {
            Some(label) => format!("{n} ({label})"),
            None => n.clone(),
        };
        let mut s = self.names.iter().map(name).collect::<Vec<_>>().join(", ");
        if let Some(p) = &self.prefix {
            s.push_str(&format!(", or a full model name starting with \"{p}\""));
        }
        s
    }
}

/// The models `spec`'s CLI accepts. Runs the CLI's list command (at most 30 seconds).
pub fn list_models(spec: &AgentSpec) -> Models {
    match spec.kind {
        AgentKind::Claude => claude_models(&spec.command),
        AgentKind::Grok => from_output(&spec.command, parse_grok),
        AgentKind::Agy => from_output(&spec.command, parse_agy),
        AgentKind::Copilot => copilot_models(&spec.command),
    }
}

/// The aliases every claude takes, for one that does not say what it offers.
pub const CLAUDE_ALIASES: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];

/// What claude offers. No prompt is sent, so this costs nothing.
fn claude_models(command: &str) -> Models {
    let mut names = Vec::new();
    let mut labels = BTreeMap::new();
    for m in ask_claude(command).unwrap_or_default() {
        // Older models are not offered, but a task may name one.
        if !m.older {
            names.push(m.name.clone());
        }
        labels.insert(m.name, m.label);
    }
    // An alias missing from the list (or all of them, without one) still works.
    for alias in CLAUDE_ALIASES {
        if !names.iter().any(|n| n == alias) {
            names.push(alias.into());
        }
    }
    Models {
        names,
        prefix: Some("claude-".into()),
        labels,
        unknown: None,
    }
}

#[derive(Debug, PartialEq)]
struct ClaudeModel {
    name: String,
    label: String,
    older: bool,
}

/// Ask claude for its models, as the Agent SDK does when it starts. `None` when it does not
/// answer that (within 10 seconds).
fn ask_claude(command: &str) -> Option<Vec<ClaudeModel>> {
    let mut child = Command::new(command)
        .args(["-p", "--verbose", "--no-session-persistence"])
        .args(["--input-format", "stream-json"])
        .args(["--output-format", "stream-json"])
        // Without the user's MCP servers, which would all start.
        .arg("--strict-mcp-config")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let ask = json!({
        "type": "control_request",
        "request_id": "models",
        "request": { "subtype": "initialize" },
    });
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let (Some(mut i), Some(o)) = (stdin, stdout) {
            let _ = writeln!(i, "{ask}");
            // Its input ends here: it has nothing else to do and stops after answering.
            drop(i);
            let mut lines = BufReader::new(o).lines().map_while(Result::ok);
            let _ = tx.send(lines.find_map(|l| parse_claude(&l)));
        }
    });
    let answer = rx.recv_timeout(Duration::from_secs(10)).ok().flatten();
    let _ = child.kill();
    let _ = child.wait();
    answer
}

/// The models in claude's answer to `initialize`; `None` for any other line.
fn parse_claude(line: &str) -> Option<Vec<ClaudeModel>> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "control_response" {
        return None;
    }
    let models = v.pointer("/response/response/models")?.as_array()?;
    let text = |m: &Value, key: &str| m.get(key).and_then(Value::as_str).map(str::to_string);
    let read = |m: &Value| {
        Some(ClaudeModel {
            name: text(m, "value")?,
            label: text(m, "displayName")?,
            older: m.get("overflow").and_then(Value::as_bool) == Some(true),
        })
    };
    // "default" stands for not naming a model.
    let named = models.iter().filter_map(read);
    Some(named.filter(|m| m.name != "default").collect())
}

/// "Opus 5.6" for "claude-opus-5-6", with or without a date at the end. `None` for a name of
/// another form.
pub fn claude_name(model: &str) -> Option<String> {
    let (model, long) = match model.strip_suffix("[1m]") {
        Some(m) => (m, " (1M context)"),
        None => (model, ""),
    };
    let mut parts = model.strip_prefix("claude-")?.split('-');
    let family = parts.next()?;
    let mut version: Vec<&str> = parts.collect();
    if version.last().is_some_and(|p| p.len() == 8) {
        version.pop();
    }
    let number = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let mut letters = family.chars();
    let first = letters.next().filter(char::is_ascii_lowercase)?;
    if version.is_empty() || !version.iter().all(number) {
        return None;
    }
    let family = format!("{}{}", first.to_ascii_uppercase(), letters.as_str());
    Some(format!("{family} {}{long}", version.join(".")))
}

fn from_output(command: &str, parse: fn(&str) -> Vec<String>) -> Models {
    let unknown = |why: String| Models {
        names: Vec::new(),
        prefix: None,
        labels: BTreeMap::new(),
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
                    labels: BTreeMap::new(),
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
        labels: BTreeMap::new(),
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
            labels: BTreeMap::new(),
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
            labels: BTreeMap::new(),
            unknown: None,
        };
        assert!(m.accepts("opus"));
        assert!(m.accepts("claude-opus-5-5"));
        assert!(!m.accepts("gpt-6"));
        assert!(!m.accepts("Opus"));
    }

    #[test]
    fn claude_says_what_its_models_are_called() {
        let line = r#"{"type":"control_response","response":{"subtype":"success","request_id":"models","response":{"commands":[],"models":[
            {"value":"default","displayName":"Default (recommended)"},
            {"value":"opus","resolvedModel":"claude-opus-5-6","displayName":"Opus 5.6"},
            {"value":"claude-opus-5-5","displayName":"Opus 5.5","overflow":true}]}}}"#;
        let model = |name: &str, label: &str, older| ClaudeModel {
            name: name.into(),
            label: label.into(),
            older,
        };
        assert_eq!(
            parse_claude(line).unwrap(),
            [
                model("opus", "Opus 5.6", false),
                model("claude-opus-5-5", "Opus 5.5", true)
            ]
        );
        assert_eq!(parse_claude(r#"{"type":"system","subtype":"init"}"#), None);
        assert_eq!(parse_claude("not json"), None);
    }

    #[test]
    fn a_claude_that_does_not_answer_takes_the_aliases() {
        let m = claude_models("/usr/bin/true");
        assert_eq!(m.names, CLAUDE_ALIASES);
        assert!(m.accepts("claude-opus-5-5"));
        assert_eq!(m.label("opus"), "opus");
        assert_eq!(m.label("claude-opus-5-5"), "Opus 5.5");
    }

    #[test]
    fn the_orchestrator_reads_names_with_their_labels() {
        let m = Models {
            names: vec!["opus".into(), "haiku".into()],
            prefix: None,
            labels: [("opus".to_string(), "Opus 5.6".to_string())].into(),
            unknown: None,
        };
        assert_eq!(m.describe(), "opus (Opus 5.6), haiku");
        assert_eq!(m.label("opus"), "Opus 5.6");
        assert_eq!(m.label("grok-4.7"), "grok-4.7");
    }

    #[test]
    fn full_claude_names_become_readable() {
        let name = |m| claude_name(m);
        assert_eq!(name("claude-opus-5-6").as_deref(), Some("Opus 5.6"));
        assert_eq!(name("claude-sonnet-5").as_deref(), Some("Sonnet 5"));
        assert_eq!(
            name("claude-haiku-4-5-20251001").as_deref(),
            Some("Haiku 4.5")
        );
        assert_eq!(
            name("claude-opus-5-6[1m]").as_deref(),
            Some("Opus 5.6 (1M context)")
        );
        for other in ["opus", "claude-3-5-sonnet-20241022", "claude-", "gpt-6"] {
            assert_eq!(name(other), None, "{other}");
        }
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
            labels: BTreeMap::new(),
            unknown: Some("no".into()),
        };
        assert!(m.accepts("whatever"));
    }
}
