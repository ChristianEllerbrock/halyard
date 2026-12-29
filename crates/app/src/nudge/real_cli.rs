//! Checks with the installed CLIs that they still report their prompt and draw it as
//! [`PromptBox`] expects. Costs a few short turns on a small model, so only by hand, in a
//! folder that claude trusts:
//!
//! `HALYARD_TRUSTED=/some/folder cargo test -p orch-app real_cli -- --ignored`

use super::PromptBox;
use orch_agents::adapter_for;
use orch_agents::config::builtin_agents;
use orch_core::bus::EventBus;
use orch_core::model::{AgentKind, ProjectId, Scope};
use orch_core::store::Store;
use orch_mcp::launcher::{orchestrator_spec, signal_setup};
use orch_mcp::prompt::Prompt;
use orch_pty::{Size, SpawnOptions, TerminalSession};
use orch_runtime::Runtime;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Cli {
    session: TerminalSession,
    prompt: Arc<Prompt>,
}

impl Cli {
    fn wait(&self, what: &str, done: impl Fn(&Cli) -> bool) {
        let start = Instant::now();
        while !done(self) {
            let late = start.elapsed() > Duration::from_secs(60);
            assert!(!late, "{what}:\n{}", self.session.text());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn shown(&self) -> Option<PromptBox> {
        PromptBox::find(&self.session.snapshot())
    }

    fn ready(&self) -> bool {
        self.prompt.ready().is_some() && self.shown().is_some_and(|p| p.is_empty())
    }

    /// As the user's keys arrive through `TerminalPanel`.
    fn key(&self, bytes: &str) {
        self.prompt.typed(bytes.as_bytes(), self.shown().is_some());
        self.session.write(bytes.as_bytes().to_vec());
        std::thread::sleep(Duration::from_millis(600));
    }
}

fn check(kind: AgentKind, model: &str) {
    let folder = std::env::var("HALYARD_TRUSTED").expect("HALYARD_TRUSTED names a folder");
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let rt = Runtime::new(store, EventBus::default(), vec![]);
    let scope = Scope::Project(ProjectId::new());
    let server = orch_mcp::serve(rt, scope, Arc::new(orch_mcp::NeverApprove));
    let server = tokio.block_on(server).unwrap();
    let dir = std::env::temp_dir().join(format!("halyard-real-{}", std::process::id()));

    let agent = builtin_agents().into_iter().find(|a| a.kind == kind);
    let agent = agent.unwrap();
    let session = server.prompt().new_session();
    let signal = signal_setup(&server, &agent, session, &dir).unwrap();
    let signal = signal.unwrap();
    let mut spec = orchestrator_spec(&agent);
    spec.extra_args.extend(signal.args);
    if kind == AgentKind::Claude {
        // Whatever the user's default is: the dialog is to come.
        spec.extra_args
            .extend(["--permission-mode", "default"].map(String::from));
    }
    let command = adapter_for(spec).interactive_command(&orch_agents::RunRequest {
        prompt:
            "This is a test of a program. Reply with just: ok. Do the same, and nothing else, for \
                 every message that starts with [Halyard]."
                .into(),
        cwd: folder.into(),
        model: Some(model.into()),
        ..Default::default()
    });
    let options = SpawnOptions {
        program: command.program,
        args: command.args,
        cwd: Some(command.cwd),
        env: [command.env, signal.env].concat(),
    };
    let size = Size {
        cols: 100,
        rows: 24,
    };
    let cli = Cli {
        session: TerminalSession::spawn(&options, size).unwrap(),
        prompt: server.prompt().clone(),
    };
    if kind == AgentKind::Copilot {
        cli.wait("it asks or starts", |c| {
            c.session.text().contains("Confirm folder trust") || c.ready()
        });
        if !cli.ready() {
            // "Yes", for this session only.
            cli.session.write(b"\r".to_vec());
        }
    }
    cli.wait("the first turn ends", Cli::ready);

    // A menu opened by a command: no hook tells of it.
    cli.key("/model");
    cli.key("\r");
    std::thread::sleep(Duration::from_secs(2));
    assert!(cli.prompt.ready().is_none());
    assert!(!cli.shown().is_some_and(|p| p.is_empty()), "a menu");
    cli.key("\x1b");
    assert!(
        cli.prompt.ready().is_none(),
        "until the user sends a prompt"
    );

    // A permission dialog, answered by the user.
    cli.key("Run this shell command, then reply ok: touch halyard-real-cli");
    cli.key("\r");
    // Its screen need not be still meanwhile.
    cli.wait("it asks for permission", |c| {
        c.shown().is_none() && c.session.text().contains("\u{276f} 1. Yes")
    });
    assert!(cli.prompt.ready().is_none(), "a dialog");
    cli.key("\r");
    cli.wait("the turn ends after the answer", Cli::ready);

    // Halyard's message.
    let message = "[Halyard] #28 is in review, web #29 failed. Look at them and carry on.";
    assert!(cli.prompt.begin());
    cli.session.write(message.as_bytes().to_vec());
    cli.wait("the message stands alone in the prompt", |c| {
        c.shown().is_some_and(|p| p.holds(message))
    });
    assert!(cli.prompt.may_send());
    cli.prompt.end(true);
    cli.session.write(b"\r".to_vec());
    cli.wait("the message starts a turn that ends", Cli::ready);

    // Unsent text of the user's.
    cli.key("draft");
    assert!(!cli.prompt.begin());
    assert!(cli.shown().is_some_and(|p| p.holds("draft")));
    server.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore = "runs the real claude"]
fn claude_reports_its_prompt() {
    check(AgentKind::Claude, "haiku");
}

#[test]
#[ignore = "runs the real copilot"]
fn copilot_reports_its_prompt() {
    check(AgentKind::Copilot, "claude-haiku-4.5");
}
