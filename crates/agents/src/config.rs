//! Loads agent definitions from agents.toml.
//!
//! Format: one `[[agent]]` table per agent.
//!
//! ```toml
//! [[agent]]
//! name = "claude"
//! kind = "claude"            # claude | grok | agy
//! command = "claude"         # optional, defaults to the kind's binary: claude / grok / agy
//! mode = "headless"          # optional: headless | interactive | acp (Agent Client Protocol; agy)
//! extra_args = ["--model", "opus"]   # optional
//! auto_approve = true        # optional, default true
//! description = "Strong at architecture and refactors"  # optional
//! ```

use anyhow::Context;
use orch_core::model::{AgentKind, AgentMode, AgentSpec};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct File {
    #[serde(default, rename = "agent")]
    agents: Vec<RawAgent>,
}

#[derive(Deserialize)]
struct RawAgent {
    name: String,
    kind: AgentKind,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    mode: AgentMode,
    #[serde(default)]
    extra_args: Vec<String>,
    #[serde(default = "default_true")]
    auto_approve: bool,
    #[serde(default)]
    description: String,
}

fn default_true() -> bool {
    true
}

impl From<RawAgent> for AgentSpec {
    fn from(raw: RawAgent) -> Self {
        AgentSpec {
            command: raw
                .command
                .unwrap_or_else(|| kind_binary(raw.kind).to_string()),
            name: raw.name,
            kind: raw.kind,
            mode: raw.mode,
            extra_args: raw.extra_args,
            auto_approve: raw.auto_approve,
            description: raw.description,
        }
    }
}

/// Default executable name for an agent kind.
pub fn kind_binary(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "claude",
        AgentKind::Grok => "grok",
        AgentKind::Agy => "agy",
        AgentKind::Copilot => "copilot",
    }
}

/// `~/.config/halyard/agents.toml` (XDG_CONFIG_HOME respected).
pub fn default_config_path() -> PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            home.join(".config")
        }
    };
    base.join("halyard").join("agents.toml")
}

/// Built-in agents used when no config file exists: claude, grok, agy and copilot,
/// headless, auto_approve.
pub fn builtin_agents() -> Vec<AgentSpec> {
    [
        (AgentKind::Claude, "Claude Code (Anthropic)"),
        (AgentKind::Grok, "Grok Build (xAI)"),
        (AgentKind::Agy, "Antigravity CLI (Google)"),
        (AgentKind::Copilot, "GitHub Copilot CLI (GitHub)"),
    ]
    .into_iter()
    .map(|(kind, description)| AgentSpec {
        name: kind_binary(kind).to_string(),
        kind,
        command: kind_binary(kind).to_string(),
        mode: AgentMode::Headless,
        extra_args: Vec::new(),
        auto_approve: true,
        description: description.to_string(),
    })
    .collect()
}

/// Parse a file of `[[agent]]` tables. Missing file → `builtin_agents()`.
/// Errors on duplicate names or invalid TOML.
pub fn load(path: &Path) -> anyhow::Result<Vec<AgentSpec>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(builtin_agents()),
        Err(e) => {
            return Err(e).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let file: File = toml::from_str(&text)
        .with_context(|| format!("invalid agent config in {}", path.display()))?;
    if file.agents.is_empty() {
        return Ok(builtin_agents());
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(file.agents.len());
    for raw in file.agents {
        if raw.name.is_empty() {
            anyhow::bail!("agent with empty name in {}", path.display());
        }
        if !seen.insert(raw.name.clone()) {
            anyhow::bail!("duplicate agent name {:?} in {}", raw.name, path.display());
        }
        out.push(raw.into());
    }
    Ok(out)
}
