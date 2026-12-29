//! Checks with the installed CLIs that they still report their prompt and draw it as
//! [`PromptBox`] expects. Costs a few short turns on a small model, so only by hand, in a
//! folder that claude trusts (one below a trusted folder will do, if it is no git repository):
//!
//! `HALYARD_TRUSTED=/some/folder cargo test -p orch-app real_cli -- --ignored`
//!
//! A small model sometimes refuses a prompt of the test, which then waits for a dialog in vain:
//! the screen it prints tells.
//!
//! The CLIs keep the sessions among the user's, and the tests leave empty `halyard-*` files.

use super::{PromptBox, shown};
use orch_agents::adapter_for;
use orch_agents::config::builtin_agents;
use orch_core::bus::EventBus;
use orch_core::model::{AgentKind, ProjectId, Scope};
use orch_core::store::Store;
use orch_mcp::McpServer;
use orch_mcp::launcher::{orchestrator_spec, signal_setup};
use orch_mcp::prompt::{Blocked, Prompt, Shown};
use orch_pty::{Size, SpawnOptions, TerminalSession};
use orch_runtime::Runtime;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Cli {
    session: TerminalSession,
    prompt: Arc<Prompt>,
    server: McpServer,
    dir: PathBuf,
    _tokio: tokio::runtime::Runtime,
}

impl Drop for Cli {
    fn drop(&mut self) {
        self.server.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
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

    fn enter(&self, text: &str) {
        self.key(text);
        self.key("\r");
    }

    /// The start of what `AppModel::type_message` does for a button.
    fn begin(&self, line: &str) -> Result<(), Blocked> {
        self.prompt.begin_asked(shown(self.shown().as_ref()))?;
        self.session.write(line.as_bytes().to_vec());
        std::thread::sleep(Duration::from_millis(400));
        Ok(())
    }

    /// All of it.
    fn ask(&self, line: &str) -> Result<(), Blocked> {
        self.begin(line)?;
        let mut before = None;
        for _ in 0..20 {
            self.prompt.may_send()?;
            let shown = self.shown();
            if shown.as_ref().is_some_and(|p| p.shows(line)) && before == shown {
                self.prompt.end(true);
                self.session.write(b"\r".to_vec());
                return Ok(());
            }
            before = shown;
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("not to be seen:\n{}", self.session.text());
    }

    fn wait_for_dialog(&self) {
        self.wait("it asks for permission", |c| {
            let text = c.session.text();
            text.contains("1. Yes")
                && self.prompt.begin_asked(Shown::Nothing) == Err(Blocked::Dialog)
        });
    }
}

/// The CLI once its first turn is over.
fn start(kind: AgentKind, model: &str) -> Cli {
    let folder = std::env::var("HALYARD_TRUSTED").expect("HALYARD_TRUSTED names a folder");
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let store = Arc::new(Store::open_in_memory().unwrap());
    let rt = Runtime::new(store, EventBus::default(), vec![]);
    let scope = Scope::Project(ProjectId::new());
    let server = orch_mcp::serve(rt, scope, Arc::new(orch_mcp::NeverApprove));
    let server = tokio.block_on(server).unwrap();
    let dir = std::env::temp_dir().join(format!("halyard-real-{}", ProjectId::new()));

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
        server,
        dir,
        _tokio: tokio,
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
    cli
}

fn check(kind: AgentKind, model: &str) {
    let cli = start(kind, model);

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
    assert_eq!(cli.prompt.may_send(), Ok(()));
    cli.prompt.end(true);
    cli.session.write(b"\r".to_vec());
    cli.wait("the message starts a turn that ends", Cli::ready);

    // Unsent text of the user's.
    cli.key("draft");
    assert!(!cli.prompt.begin());
    assert!(cli.shown().is_some_and(|p| p.holds("draft")));
}

/// The lines of "Status" and "Wrap up".
fn check_buttons(kind: AgentKind, model: &str) {
    let cli = start(kind, model);
    let settle = || std::thread::sleep(Duration::from_millis(2100));
    // As long as the real ones, but nothing a small model would set out to do or refuse.
    let short = "Status check of the test: please reply with just ok.";
    let fill = "I am testing how a long text is shown. Please reply with just ok and use no \
                tool. The rest is only sample text:";
    let long = format!("{fill} {}", orch_runtime::DEFAULT_WRAP_UP);
    let long: String = long.chars().take(980).collect();
    let longer = format!("{fill} {}", orch_runtime::DEFAULT_WORKSPACE_WRAP_UP);
    let command =
        "Please run this harmless command with your shell tool in the foreground, then reply ok: ";

    // While idle, on a high and a low screen: whole, cut off or folded up.
    for (cols, rows) in [(100, 24), (70, 11)] {
        cli.session.resize(Size { cols, rows });
        settle();
        for line in [short, &long, &longer] {
            assert_eq!(cli.ask(line), Ok(()), "{cols}x{rows}");
            cli.wait("the line starts a turn that ends", Cli::ready);
        }
    }
    let (cols, rows) = (100, 24);
    cli.session.resize(Size { cols, rows });
    settle();

    // With a dialog open, and then while the approved command runs.
    for line in [short, &longer] {
        cli.enter(&format!("{command}python3 -c 'import time; time.sleep(9)'"));
        cli.wait_for_dialog();
        assert_eq!(cli.ask(line), Err(Blocked::Dialog));
        assert!(cli.session.text().contains("1. Yes"), "nothing was typed");
        cli.key("\r");
        settle();
        assert!(cli.prompt.ready().is_none(), "in a turn");
        assert_eq!(cli.ask(line), Ok(()));
        cli.wait("the turn or the next one ends", |c| {
            c.ready() && c.session.idle_for() > super::SILENT
        });
    }

    // While it only writes, the line gets a turn of its own.
    cli.enter("Write the numbers from 1 to 200 in words, one line each. Use no tool.");
    settle();
    assert_eq!(cli.ask(short), Ok(()));
    cli.wait("all is said", |c| {
        c.ready() && c.session.idle_for() > super::SILENT && c.session.text().contains(short)
    });

    // A dialog that comes before Return.
    cli.enter(&format!("{command}touch halyard-late"));
    assert_eq!(cli.begin(short), Ok(()));
    cli.wait("a dialog", |c| c.prompt.may_send().is_err());
    assert_eq!(cli.prompt.may_send(), Err(Blocked::Dialog));
    cli.prompt.end(false);
    std::thread::sleep(Duration::from_secs(1));
    // Return would answer copilot's dialog. claude's leaves the keys to the prompt.
    cli.key("\x03");
    cli.wait("the prompt is back", |c| c.shown().is_some());
    settle();
    if cli.shown().unwrap().shown() == Shown::Text {
        assert!(cli.ask(short).is_err());
        cli.key("\x03");
    }
    cli.wait("the prompt is empty", |c| {
        c.shown().is_some_and(|p| p.shown() == Shown::Empty)
    });
    cli.enter("Reply ok");
    cli.wait("the turn ends", Cli::ready);

    // A declined dialog, which nothing reports.
    cli.enter(&format!("{command}touch halyard-declined"));
    cli.wait_for_dialog();
    cli.key("\x1b");
    settle();
    assert!(cli.prompt.ready().is_none());
    assert_eq!(cli.ask(short), Ok(()));
    cli.wait("the line starts a turn that ends", Cli::ready);

    // A menu, and a draft of the user's, also with the cursor at its start.
    cli.enter("/model");
    settle();
    assert_eq!(cli.ask(short), Err(Blocked::NoPrompt));
    cli.key("\x1b");
    cli.key("draft");
    settle();
    assert_eq!(cli.ask(short), Err(Blocked::Unsent));
    cli.key("\x01");
    settle();
    assert_eq!(cli.ask(short), Err(Blocked::Unsent));
    assert!(cli.shown().is_some_and(|p| p.text == "draft"));
}

#[test]
#[ignore = "runs the real claude"]
fn claude_reports_its_prompt() {
    check(AgentKind::Claude, "haiku");
}

#[test]
#[ignore = "runs the real claude"]
fn claude_takes_a_buttons_line() {
    check_buttons(AgentKind::Claude, "haiku");
}

#[test]
#[ignore = "runs the real claude"]
fn claude_reports_a_sub_agents_dialog() {
    let cli = start(AgentKind::Claude, "haiku");
    cli.enter(
        "Start one sub-agent with your Agent tool. It is to run this shell command and nothing \
         else: touch halyard-sub",
    );
    cli.wait_for_dialog();
    assert_eq!(cli.ask("[Halyard] Status?"), Err(Blocked::Dialog));
    cli.key("\x1b");
}

#[test]
#[ignore = "runs the real copilot"]
fn copilot_takes_a_buttons_line() {
    check_buttons(AgentKind::Copilot, "claude-haiku-4.5");
}

#[test]
#[ignore = "runs the real copilot"]
fn copilot_reports_its_prompt() {
    check(AgentKind::Copilot, "claude-haiku-4.5");
}
