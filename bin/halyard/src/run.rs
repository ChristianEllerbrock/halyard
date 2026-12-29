//! Headless orchestration: run the orchestrator AI against a repo from the terminal.

use anyhow::{Context, Result, bail};
use orch_agents::adapter_for;
use orch_agents::config::{default_config_path, load};
use orch_agents::mcp_link::loads_per_session;
use orch_core::bus::{BusEvent, EventBus};
use orch_core::model::{AgentEventKind, Project, ProjectId, Task, TaskId, TaskState};
use orch_core::store::Store;
use orch_mcp::launcher::{
    Subject, orchestrator_request, orchestrator_spec, write_claude_mcp_config,
};
use orch_mcp::{AutoApprove, MergeApprover};
use orch_runtime::{Runtime, default_db_path, migrate_legacy_data};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Asks on the terminal before each merge.
struct StdinApprover {
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl MergeApprover for StdinApprover {
    fn approve(
        &self,
        task: &Task,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> {
        let lock = self.lock.clone();
        let title = task.title.clone();
        let branch = task.branch.clone().unwrap_or_default();
        Box::pin(async move {
            let _g = lock.lock().await;
            tokio::task::spawn_blocking(move || {
                eprint!("\nMerge task \"{title}\" ({branch}) into the current branch? [y/N] ");
                let _ = std::io::stderr().flush();
                let mut line = String::new();
                if std::io::stdin().lock().read_line(&mut line).is_err() {
                    return false;
                }
                matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
            })
            .await
            .unwrap_or(false)
        })
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let t: String = s.chars().take(max).collect();
        format!("{t}…")
    }
}

pub async fn run(
    repo: PathBuf,
    goal: String,
    orchestrator: Option<String>,
    auto_merge: bool,
) -> Result<i32> {
    let agents = load(&default_config_path()).context("loading agent config")?;
    if let Err(e) = migrate_legacy_data() {
        eprintln!("halyard: could not copy data from the old location: {e}");
    }
    let db = default_db_path();
    if let Some(dir) = db.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let store = Store::open(&db).context("opening database")?;
    let rt = Runtime::new(Arc::new(store), EventBus::default(), agents.clone());
    rt.recover(&db.with_file_name("run"))
        .context("checking for interrupted tasks")?;

    let root = repo
        .canonicalize()
        .with_context(|| format!("repo path {}", repo.display()))?;
    let existing = rt
        .store()
        .list_projects()?
        .into_iter()
        .find(|p| p.root == root);
    let project = match existing {
        Some(p) => p,
        None => Project {
            id: ProjectId::new(),
            name: root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "project".into()),
            root: root.clone(),
            orchestrator_agent: orchestrator.clone().unwrap_or_else(|| "claude".into()),
            created_at: chrono::Utc::now(),
        },
    };
    let project = rt.add_project(project)?;

    let name = orchestrator.unwrap_or_else(|| project.orchestrator_agent.clone());
    let agent = match agents
        .iter()
        .find(|a| a.name == name && loads_per_session(a.kind))
    {
        Some(a) => a.clone(),
        None => bail!(
            "only claude or copilot can be the orchestrator here (grok and agy can in the app)"
        ),
    };

    let approver: Arc<dyn MergeApprover> = if auto_merge {
        Arc::new(AutoApprove)
    } else {
        Arc::new(StdinApprover {
            lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    };
    let server = orch_mcp::serve(rt.clone(), project.id, approver).await?;
    let run_dir = db
        .parent()
        .map(|p| p.join("run"))
        .unwrap_or_else(|| "run".into());
    let cfg_path = write_claude_mcp_config(&server, &run_dir)?;

    let model = rt.default_model(&agent.name);
    let context = rt.session_context(project.id);
    let req = orchestrator_request(
        &Subject::Project(project),
        &agents,
        cfg_path,
        goal,
        None,
        model,
        context,
        // Nobody types into this session.
        false,
    );
    let adapter = adapter_for(orchestrator_spec(&agent));
    let spec = adapter.headless_command(&req);

    // Worker progress.
    let mut rx = rt.bus().subscribe();
    let progress = tokio::spawn(async move {
        let mut seen: HashMap<TaskId, TaskState> = HashMap::new();
        while let Ok(ev) = rx.recv().await {
            if let BusEvent::TaskChanged(t) = ev
                && seen.insert(t.id, t.state) != Some(t.state)
            {
                let mut line = format!(
                    "  [task {}] {} ({}): {:?}",
                    t.id.short(),
                    t.title,
                    t.agent,
                    t.state
                );
                if t.state == TaskState::Failed
                    && let Some(e) = &t.error
                {
                    line.push_str(&format!(" - {e}"));
                }
                println!("{line}");
            }
        }
    });

    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(spec.env.iter().cloned())
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            server.shutdown();
            bail!("could not start '{}': {e}", spec.program);
        }
    };

    let mut parser = adapter.new_parser();
    let mut lines = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
    let mut success = false;
    let mut mid_delta = false;
    while let Some(line) = lines.next_line().await? {
        for kind in parser.parse_line(&line) {
            match kind {
                AgentEventKind::Text { text, delta } => {
                    if delta {
                        print!("{text}");
                        let _ = std::io::stdout().flush();
                        mid_delta = true;
                        continue;
                    }
                    if mid_delta {
                        println!();
                        mid_delta = false;
                    }
                    println!("{text}");
                }
                other => {
                    if mid_delta {
                        println!();
                        mid_delta = false;
                    }
                    match other {
                        AgentEventKind::ToolStart { name, input, .. } => {
                            println!("  ⚙ {name} {}", truncate(&input.to_string(), 120));
                        }
                        AgentEventKind::ToolEnd {
                            output,
                            is_error: true,
                            ..
                        } => {
                            println!("  ✗ {}", truncate(&output.unwrap_or_default(), 200));
                        }
                        AgentEventKind::Result {
                            success: ok,
                            text,
                            cost_usd,
                            ..
                        } => {
                            success = ok;
                            println!(
                                "\n== orchestrator finished ({ok}) cost ${:.2} ==",
                                cost_usd.unwrap_or(0.0)
                            );
                            if let Some(t) = text {
                                println!("{t}");
                            }
                        }
                        AgentEventKind::Error { message } => println!("  ! {message}"),
                        _ => {}
                    }
                }
            }
        }
    }
    let _ = child.wait().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.shutdown();
    progress.abort();
    Ok(if success { 0 } else { 1 })
}
