//! Hand-written argument parsing (no clap, to keep the binary small).

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Open the desktop app, optionally adding and selecting a repository.
    Gui {
        open: Option<PathBuf>,
    },
    Version,
    Help,
    /// MCP stdio bridge to the app's server for CLIs without HTTP MCP config per session.
    McpStdio,
    /// Run a command with a credential set of the project (used by worker agents).
    With {
        set: String,
        command: Vec<String>,
    },
    Run {
        repo: PathBuf,
        goal: String,
        orchestrator: Option<String>,
        auto_merge: bool,
    },
}

/// Parse the arguments *without* the program name.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Command::Gui { open: None });
    };
    match first.as_str() {
        "--version" | "-V" => Ok(Command::Version),
        "--help" | "-h" | "help" => Ok(Command::Help),
        "run" => parse_run(args),
        "with" => {
            let set = args
                .next()
                .ok_or("with needs the name of a credential set")?;
            if args.next().as_deref() != Some("--") {
                return Err("with needs \"--\" between the set and the command".into());
            }
            let command: Vec<String> = args.collect();
            if command.is_empty() {
                return Err("with needs a command after \"--\"".into());
            }
            Ok(Command::With { set, command })
        }
        "mcp-stdio" => match args.next() {
            None => Ok(Command::McpStdio),
            Some(extra) => Err(format!("unexpected argument '{extra}'")),
        },
        other if other.starts_with('-') => Err(format!("unknown flag '{other}'")),
        path => match args.next() {
            None => Ok(Command::Gui {
                open: Some(PathBuf::from(path)),
            }),
            Some(extra) => Err(format!("unexpected argument '{extra}'")),
        },
    }
}

fn parse_run(args: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut repo: Option<PathBuf> = None;
    let mut goal: Vec<String> = Vec::new();
    let mut orchestrator = None;
    let mut auto_merge = false;
    let mut args = args;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--auto-merge" => auto_merge = true,
            "--orchestrator" => {
                orchestrator = Some(args.next().ok_or("--orchestrator needs an agent name")?);
            }
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}'")),
            _ if repo.is_none() => repo = Some(PathBuf::from(a)),
            _ => goal.push(a),
        }
    }
    let repo = repo.ok_or("run needs a <repo-path>")?;
    if goal.is_empty() {
        return Err("run needs a <goal>".into());
    }
    Ok(Command::Run {
        repo,
        goal: goal.join(" "),
        orchestrator,
        auto_merge,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn mcp_stdio_takes_no_arguments() {
        assert_eq!(p(&["mcp-stdio"]), Ok(Command::McpStdio));
        assert!(p(&["mcp-stdio", "x"]).is_err());
    }

    #[test]
    fn with_takes_a_set_and_a_command() {
        assert_eq!(
            p(&["with", "staging", "--", "npm", "test", "--", "-x"]),
            Ok(Command::With {
                set: "staging".into(),
                command: ["npm", "test", "--", "-x"].map(String::from).to_vec(),
            })
        );
        assert!(p(&["with"]).is_err());
        assert!(p(&["with", "staging", "npm"]).is_err());
        assert!(p(&["with", "staging", "--"]).is_err());
    }

    #[test]
    fn no_args_is_gui() {
        assert_eq!(p(&[]), Ok(Command::Gui { open: None }));
    }

    #[test]
    fn path_opens_gui_with_project() {
        assert_eq!(
            p(&["."]),
            Ok(Command::Gui {
                open: Some(PathBuf::from("."))
            })
        );
        assert!(p(&["a", "b"]).is_err());
        assert!(p(&["--nope"]).is_err());
    }

    #[test]
    fn version_and_help() {
        assert_eq!(p(&["--version"]), Ok(Command::Version));
        assert_eq!(p(&["--help"]), Ok(Command::Help));
        assert_eq!(p(&["-h"]), Ok(Command::Help));
    }

    #[test]
    fn run_joins_goal() {
        assert_eq!(
            p(&["run", "/repo", "fix", "the", "bug"]),
            Ok(Command::Run {
                repo: "/repo".into(),
                goal: "fix the bug".into(),
                orchestrator: None,
                auto_merge: false,
            })
        );
    }

    #[test]
    fn run_flags_anywhere() {
        assert_eq!(
            p(&[
                "run",
                "--auto-merge",
                "/r",
                "do",
                "--orchestrator",
                "claude2",
                "it"
            ]),
            Ok(Command::Run {
                repo: "/r".into(),
                goal: "do it".into(),
                orchestrator: Some("claude2".into()),
                auto_merge: true,
            })
        );
    }

    #[test]
    fn errors() {
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["run"]).is_err());
        assert!(p(&["run", "/r"]).is_err());
        assert!(
            p(&["run", "/r", "g", "--nope"])
                .unwrap_err()
                .contains("--nope")
        );
        assert!(p(&["run", "/r", "g", "--orchestrator"]).is_err());
    }
}
