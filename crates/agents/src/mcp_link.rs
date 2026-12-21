//! Registering Halyard's MCP bridge (`halyard mcp-stdio`) with CLIs that cannot load an MCP
//! server per session (grok, agy), so they can act as orchestrator.
//!
//! The registration is a fixed entry in the CLI's own config, made with the CLI's own
//! `mcp add` / `mcp remove` commands and only when the user asks for it. It holds no secret:
//! the bridge reads the server address and token from the environment Halyard sets for the
//! orchestrator it launches, so other sessions of the CLI get no tools from it.

use orch_core::model::{AgentKind, AgentSpec};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Name of the MCP server entry in the CLI's config (also the tool prefix the model sees).
pub const SERVER_NAME: &str = "halyard";
/// Argument that makes the Halyard binary act as the stdio bridge.
pub const BRIDGE_ARG: &str = "mcp-stdio";

/// Whether an agent can be the orchestrator, and what is missing if not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpLink {
    /// Loads Halyard's MCP server per session (claude, copilot): nothing to set up.
    Builtin,
    /// The bridge is registered and points at this Halyard binary.
    Connected,
    /// Not registered.
    NotConnected,
    /// Registered, but for another binary (the app moved, or another build).
    Outdated { command: String },
    /// The status could not be read (CLI missing, unexpected output).
    Unknown(String),
}

impl McpLink {
    /// True when the agent can be started as orchestrator right now.
    pub fn is_ready(&self) -> bool {
        matches!(self, McpLink::Builtin | McpLink::Connected)
    }
}

/// The command (program, args) that registers the bridge for `agent`, or None if the kind
/// does not need or support it. Shown to the user before it runs.
pub fn connect_command(agent: &AgentSpec, exe: &Path) -> Option<Vec<String>> {
    let exe = exe.to_string_lossy().into_owned();
    match agent.kind {
        AgentKind::Grok => Some(vec![
            agent.command.clone(),
            "mcp".into(),
            "add".into(),
            "--scope".into(),
            "user".into(),
            SERVER_NAME.into(),
            exe,
            BRIDGE_ARG.into(),
        ]),
        AgentKind::Agy => Some(vec![
            agent.command.clone(),
            "mcp".into(),
            "add".into(),
            SERVER_NAME.into(),
            exe,
            BRIDGE_ARG.into(),
        ]),
        AgentKind::Claude | AgentKind::Copilot => None,
    }
}

/// The command that removes the registration again.
pub fn disconnect_command(agent: &AgentSpec) -> Option<Vec<String>> {
    match agent.kind {
        AgentKind::Grok => Some(vec![
            agent.command.clone(),
            "mcp".into(),
            "remove".into(),
            "--scope".into(),
            "user".into(),
            SERVER_NAME.into(),
        ]),
        AgentKind::Agy => Some(vec![
            agent.command.clone(),
            "mcp".into(),
            "remove".into(),
            SERVER_NAME.into(),
        ]),
        AgentKind::Claude | AgentKind::Copilot => None,
    }
}

/// Read the registration status (runs the CLI or reads its config; blocking, ~1 s).
pub fn status(agent: &AgentSpec, exe: &Path) -> McpLink {
    match agent.kind {
        AgentKind::Claude | AgentKind::Copilot => McpLink::Builtin,
        AgentKind::Grok => grok_status(agent, exe),
        AgentKind::Agy => agy_status(exe),
    }
}

/// Whether the CLI takes Halyard's MCP server on its command line (see
/// [`crate::RunRequest::mcp_config`]) instead of through the registered bridge.
pub fn loads_per_session(kind: AgentKind) -> bool {
    matches!(kind, AgentKind::Claude | AgentKind::Copilot)
}

/// Run a connect/disconnect command; Ok(output) or Err(stderr).
pub fn run(cmd: &[String]) -> Result<String, String> {
    let (program, args) = cmd.split_first().ok_or("empty command")?;
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

/// The Halyard binary the bridge entry should point at. Inside an AppImage that is the
/// .AppImage file (`$APPIMAGE`): the binary itself sits in a mount that changes each launch.
pub fn current_exe() -> std::io::Result<PathBuf> {
    if let Some(image) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(image));
    }
    let exe = std::env::current_exe()?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

fn grok_status(agent: &AgentSpec, exe: &Path) -> McpLink {
    let out = match Command::new(&agent.command)
        .args(["mcp", "list", "--json"])
        .output()
    {
        Ok(o) => o,
        Err(e) => return McpLink::Unknown(format!("could not run {}: {e}", agent.command)),
    };
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return McpLink::Unknown(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    grok_status_from_json(&text, exe)
}

/// `grok mcp list --json` prints a JSON array of entries, or a plain message when empty.
fn grok_status_from_json(text: &str, exe: &Path) -> McpLink {
    let Ok(serde_json::Value::Array(entries)) = serde_json::from_str::<serde_json::Value>(text)
    else {
        return McpLink::NotConnected;
    };
    let entry = entries.iter().find(|e| {
        e.get("name").and_then(|n| n.as_str()) == Some(SERVER_NAME)
            && e.get("scope").and_then(|s| s.as_str()).unwrap_or("user") == "user"
    });
    match entry {
        None => McpLink::NotConnected,
        Some(e) => entry_link(e, exe),
    }
}

fn agy_status(exe: &Path) -> McpLink {
    let Some(home) = std::env::var_os("HOME") else {
        return McpLink::Unknown("HOME is not set".into());
    };
    let path = PathBuf::from(home).join(".gemini/config/mcp_config.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => agy_status_from_json(&text, exe),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => McpLink::NotConnected,
        Err(e) => McpLink::Unknown(format!("could not read {}: {e}", path.display())),
    }
}

/// agy's `~/.gemini/config/mcp_config.json`: `{"mcpServers": {name: {command, args, ...}}}`.
fn agy_status_from_json(text: &str, exe: &Path) -> McpLink {
    // agy creates the file empty before any server is added.
    if text.trim().is_empty() {
        return McpLink::NotConnected;
    }
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return McpLink::Unknown(format!("unreadable agy MCP config: {e}")),
    };
    match v.pointer(&format!("/mcpServers/{SERVER_NAME}")) {
        None => McpLink::NotConnected,
        Some(e) => entry_link(e, exe),
    }
}

fn entry_link(e: &serde_json::Value, exe: &Path) -> McpLink {
    let command = e
        .get("command")
        .and_then(|c| c.as_str())
        .unwrap_or_default()
        .to_string();
    let args: Vec<&str> = e
        .get("args")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str()).collect())
        .unwrap_or_default();
    if Path::new(&command) == exe && args == [BRIDGE_ARG] {
        McpLink::Connected
    } else {
        McpLink::Outdated { command }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orch_core::model::AgentMode;

    fn agent(kind: AgentKind, command: &str) -> AgentSpec {
        AgentSpec {
            name: command.into(),
            kind,
            command: command.into(),
            mode: AgentMode::Headless,
            extra_args: vec![],
            auto_approve: false,
            description: String::new(),
        }
    }

    const EXE: &str = "/Applications/Halyard.app/Contents/MacOS/halyard";

    #[test]
    fn grok_list_output() {
        let exe = Path::new(EXE);
        assert_eq!(
            grok_status_from_json("No MCP servers configured.", exe),
            McpLink::NotConnected
        );
        let ok = format!(
            r#"[{{"name":"other","command":"x","args":[],"scope":"user"}},
               {{"name":"halyard","command":"{EXE}","args":["mcp-stdio"],"enabled":true,"scope":"user"}}]"#
        );
        assert_eq!(grok_status_from_json(&ok, exe), McpLink::Connected);
        let moved =
            r#"[{"name":"halyard","command":"/old/halyard","args":["mcp-stdio"],"scope":"user"}]"#;
        assert_eq!(
            grok_status_from_json(moved, exe),
            McpLink::Outdated {
                command: "/old/halyard".into()
            }
        );
        // A project-scoped entry of the same name is not ours.
        let project = format!(
            r#"[{{"name":"halyard","command":"{EXE}","args":["mcp-stdio"],"scope":"project"}}]"#
        );
        assert_eq!(grok_status_from_json(&project, exe), McpLink::NotConnected);
    }

    #[test]
    fn agy_config() {
        let exe = Path::new(EXE);
        assert_eq!(
            agy_status_from_json(r#"{"mcpServers":{}}"#, exe),
            McpLink::NotConnected
        );
        assert_eq!(agy_status_from_json(" \n", exe), McpLink::NotConnected);
        let ok =
            format!(r#"{{"mcpServers":{{"halyard":{{"command":"{EXE}","args":["mcp-stdio"]}}}}}}"#);
        assert_eq!(agy_status_from_json(&ok, exe), McpLink::Connected);
        assert!(matches!(
            agy_status_from_json("{", exe),
            McpLink::Unknown(_)
        ));
    }

    #[test]
    fn commands() {
        let exe = Path::new(EXE);
        assert_eq!(
            connect_command(&agent(AgentKind::Grok, "grok"), exe).unwrap(),
            [
                "grok",
                "mcp",
                "add",
                "--scope",
                "user",
                "halyard",
                EXE,
                "mcp-stdio"
            ]
        );
        assert_eq!(
            connect_command(&agent(AgentKind::Agy, "agy"), exe).unwrap(),
            ["agy", "mcp", "add", "halyard", EXE, "mcp-stdio"]
        );
        assert_eq!(
            disconnect_command(&agent(AgentKind::Agy, "agy")).unwrap(),
            ["agy", "mcp", "remove", "halyard"]
        );
        assert!(connect_command(&agent(AgentKind::Claude, "claude"), exe).is_none());
        assert_eq!(
            status(&agent(AgentKind::Claude, "claude"), exe),
            McpLink::Builtin
        );
    }
}
