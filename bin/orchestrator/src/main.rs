mod cli;
mod run;

use cli::Command;
use std::process::ExitCode;

const USAGE: &str = "\
Usage:
  orchestrator                     open the GUI
  orchestrator <repo-path>         open the GUI with that repository added and selected
  orchestrator --version           print the version
  orchestrator --help              print this help
  orchestrator run <repo-path> <goal...> [--orchestrator <agent-name>] [--auto-merge]
                                   run an orchestration headless from the terminal
  orchestrator mcp-stdio           MCP stdio bridge to the app (used by orchestrator CLIs)";

fn main() -> ExitCode {
    // Agents we start (also inside terminal panes, which inherit our environment) must not
    // believe they run nested inside another Claude Code session.
    // SAFETY: called first thing in main, before any other thread exists.
    unsafe {
        std::env::remove_var("CLAUDECODE");
        std::env::remove_var("CLAUDE_CODE_ENTRYPOINT");
    }
    let command = match cli::parse(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match command {
        Command::Version => {
            println!("orchestrator {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::Help => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Command::McpStdio => {
            // stdout carries the protocol: no tracing output there.
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("error: could not start async runtime: {e}");
                    return ExitCode::from(1);
                }
            };
            match rt.block_on(orch_mcp::bridge::run_stdio_from_env()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e:#}");
                    ExitCode::from(1)
                }
            }
        }
        Command::Gui { open } => {
            init_tracing();
            orch_app::run(open);
            ExitCode::SUCCESS
        }
        Command::Run {
            repo,
            goal,
            orchestrator,
            auto_merge,
        } => {
            init_tracing();
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("error: could not start async runtime: {e}");
                    return ExitCode::from(1);
                }
            };
            match rt.block_on(run::run(repo, goal, orchestrator, auto_merge)) {
                Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
                Err(e) => {
                    eprintln!("error: {e:#}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

fn init_tracing() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
}
