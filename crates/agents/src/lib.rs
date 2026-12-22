//! Adapters for AI coding CLIs (claude, grok, agy, copilot).
//!
//! An adapter knows how to build the command line for a CLI and how to turn the CLI's
//! stream-json stdout into normalized [`AgentEventKind`]s.

use orch_core::model::{AgentEventKind, AgentKind, AgentSpec};
use std::path::PathBuf;

pub mod acp;
pub mod agy;
pub mod claude;
pub mod config;
pub mod copilot;
pub mod grok;
pub mod mcp_link;
pub mod models;

/// What to run: given to an adapter to build a command.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunRequest {
    pub prompt: String,
    /// Working directory (the task's worktree).
    pub cwd: PathBuf,
    /// Resume this CLI session (follow-up message) instead of starting a new one.
    pub resume_session: Option<String>,
    /// Path to an MCP config JSON file to load (orchestrator only). Adapters whose CLI has
    /// no per-run MCP flag ignore it.
    pub mcp_config: Option<PathBuf>,
    /// Extra system prompt text (orchestrator role instructions).
    pub system_prompt: Option<String>,
    /// The model to run (`--model`); the CLI's default when `None`.
    pub model: Option<String>,
    /// Folders outside `cwd` the agent may also look into (a workspace's other repositories).
    pub extra_dirs: Vec<PathBuf>,
}

/// `--add-dir <dir>` per extra folder; all CLIs take it. Must not come right before a
/// positional prompt: claude's takes every following value.
pub(crate) fn dir_args(req: &RunRequest) -> Vec<String> {
    req.extra_dirs
        .iter()
        .flat_map(|d| ["--add-dir".to_string(), d.to_string_lossy().into_owned()])
        .collect()
}

/// `--model <m>` for a request that names one. Comes after the agent's `extra_args`, so a
/// task's model wins over a model configured for the agent.
pub(crate) fn model_args(req: &RunRequest) -> Vec<String> {
    req.model
        .iter()
        .flat_map(|m| ["--model".to_string(), m.clone()])
        .collect()
}

/// A fully built process invocation.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
}

/// Turns one CLI's stdout lines into normalized events. Stateful, one per run.
pub trait StreamParser: Send {
    /// Parse one line of stdout. Blank or unknown lines return an empty Vec; malformed JSON
    /// returns a single `AgentEventKind::Error`. Never panics.
    fn parse_line(&mut self, line: &str) -> Vec<AgentEventKind>;
}

pub trait AgentAdapter: Send + Sync {
    fn spec(&self) -> &AgentSpec;
    /// Non-interactive run printing stream-json to stdout.
    fn headless_command(&self, req: &RunRequest) -> CommandSpec;
    /// The CLI's interactive TUI, started with `req.prompt` as its first message if non-empty.
    fn interactive_command(&self, req: &RunRequest) -> CommandSpec;
    fn new_parser(&self) -> Box<dyn StreamParser>;
    /// The CLI's ACP server (see [`acp`]), for agents run in `AgentMode::Acp`; `None` when the
    /// CLI has none.
    fn acp_command(&self, _req: &RunRequest) -> Option<CommandSpec> {
        None
    }
}

/// `events` as those of the sub-agent that tool call `id` started.
fn of_subagent(id: &str, events: Vec<AgentEventKind>) -> Vec<AgentEventKind> {
    let wrap = |event| AgentEventKind::Subagent {
        id: id.to_string(),
        event: Box::new(event),
    };
    events.into_iter().map(wrap).collect()
}

/// `spec` for a question that needs no changes: no blanket approval, and only tools that read
/// files. In a run without a terminal every CLI refuses what would need an approval.
pub fn read_only(spec: &AgentSpec) -> AgentSpec {
    let mut spec = spec.clone();
    spec.auto_approve = false;
    let args: &[&str] = match spec.kind {
        AgentKind::Claude => &[
            "--tools",
            "Read,Grep,Glob",
            "--strict-mcp-config",
            // Not in the user's list of sessions to resume.
            "--no-session-persistence",
        ],
        AgentKind::Grok => &[
            "--tools",
            "read_file,grep,list_dir",
            "--deny",
            "MCPTool(*)",
            "--no-subagents",
        ],
        AgentKind::Agy => &["--mode", "plan", "--sandbox"],
        AgentKind::Copilot => &[
            "--deny-tool=write",
            "--deny-tool=shell",
            "--deny-tool=url",
            "--disable-builtin-mcps",
        ],
    };
    spec.extra_args.extend(args.iter().map(|a| a.to_string()));
    spec
}

/// Build the adapter matching `spec.kind`.
pub fn adapter_for(spec: AgentSpec) -> Box<dyn AgentAdapter> {
    match spec.kind {
        AgentKind::Claude => Box::new(claude::ClaudeAdapter::new(spec)),
        AgentKind::Grok => Box::new(grok::GrokAdapter::new(spec)),
        AgentKind::Agy => Box::new(agy::AgyAdapter::new(spec)),
        AgentKind::Copilot => Box::new(copilot::CopilotAdapter::new(spec)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_only_run_is_never_approved_blindly() {
        for mut spec in config::builtin_agents() {
            spec.auto_approve = true;
            let req = RunRequest {
                prompt: "why?".into(),
                ..Default::default()
            };
            let all = adapter_for(spec.clone()).headless_command(&req).args;
            let args = adapter_for(read_only(&spec)).headless_command(&req).args;
            let blind = [
                "bypassPermissions",
                "--always-approve",
                "--dangerously-skip-permissions",
                "--allow-all",
            ];
            let has = |args: &[String]| args.iter().any(|a| blind.contains(&a.as_str()));
            assert!(has(&all) && !has(&args), "{}: {args:?}", spec.name);
        }
    }
}
