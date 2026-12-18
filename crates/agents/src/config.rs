//! Loads agent definitions from agents.toml.

use orch_core::model::AgentSpec;
use std::path::{Path, PathBuf};

/// `~/.config/orchestrator/agents.toml` (XDG_CONFIG_HOME respected).
pub fn default_config_path() -> PathBuf {
    todo!()
}

/// Built-in agents used when no config file exists: claude, grok and agy, headless, auto_approve.
pub fn builtin_agents() -> Vec<AgentSpec> {
    todo!()
}

/// Parse a file of `[[agent]]` tables. Missing file → `builtin_agents()`.
/// Errors on duplicate names or invalid TOML.
pub fn load(path: &Path) -> anyhow::Result<Vec<AgentSpec>> {
    let _ = path;
    todo!()
}
