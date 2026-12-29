//! "Status", "Wrap up" and "Wrap up, then quit" in the whole window, with a small program in
//! place of the orchestrator's CLI. The app takes its folders from the environment, so this runs
//! only by hand, alone and in folders of its own:
//!
//! `T=$(mktemp -d) && XDG_DATA_HOME=$T/data XDG_CONFIG_HOME=$T/config HALYARD_TEST=$T \
//!  cargo test -p orch-app asking_in_the_window -- --ignored`

use super::*;
use gpui_kit::gpui::{TestAppContext, VisualTestContext};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Draws claude's prompt, or a dialog while the file `dialog` is in its folder. What is sent
/// goes to the file `sent`.
const CLI: &str = r#"#!/usr/bin/env python3
import os, select, sys, tty
if not sys.stdin.isatty(): sys.exit(1)
tty.setraw(0)
text, shown = "", None
while True:
    if select.select([0], [], [], 0.02)[0]:
        for c in os.read(0, 65536).decode():
            if c == "\r":
                with open("sent", "a") as f: f.write(text + "\n")
                text = ""
            elif c == "\x7f": text = ""
            else: text += c
    now = (text, os.path.exists("dialog"), os.get_terminal_size(0))
    if now == shown: continue
    shown = now
    line, wide = "\u2500" * now[2].columns, now[2].columns - 2
    if now[1]: out = line + "\r\n Do you want to proceed?\r\n \u276f 1. Yes\x1b[?25l"
    else:
        rows = [text[i:i + wide] for i in range(0, len(text), wide)][-3:] or [""]
        cut = len(text) > 3 * wide
        out = ("\u2500\u2500\u2500 \u2191 9 more " + line[14:] if cut else line) + "\r\n"
        out += "\r\n".join(("  " if i or cut else "\u276f ") + r for i, r in enumerate(rows))
        out += "\r\n" + line + "\x1b[%d;%dH\x1b[?25h" % (len(rows) + 1, len(rows[-1]) + 3)
    os.write(1, ("\x1b[2J\x1b[H" + out).encode())
"#;

struct Test<'a> {
    workspace: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

impl Test<'_> {
    /// Let the app and the programs run for a while.
    fn run(&mut self, time: Duration) {
        let start = Instant::now();
        while start.elapsed() < time {
            let step = Duration::from_millis(20);
            std::thread::sleep(step);
            self.cx.executor().advance_clock(step);
            self.cx.run_until_parked();
        }
    }

    fn update<R>(
        &mut self,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |w, cx| f(w, window, cx)));
        self.run(Duration::from_millis(1500));
        done
    }

    fn error(&mut self) -> Option<String> {
        self.update(|w, _, _| w.error.clone())
    }

    fn stuck(&mut self) -> Vec<Option<String>> {
        self.update(|w, _, _| w.quit_after.iter().flatten().map(|q| q.1.clone()).collect())
    }
}

fn sent(root: &Path) -> Vec<String> {
    let sent = std::fs::read_to_string(root.join("sent")).unwrap_or_default();
    sent.lines().map(String::from).collect()
}

fn repository(folder: &Path, name: &str) -> PathBuf {
    let root = folder.join(name);
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output();
        assert!(done.unwrap().status.success());
    };
    git(&["init", "-q"]);
    let user = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    git(&[&user[..], &["commit", "-q", "--allow-empty", "-m", "first"]].concat());
    root
}

#[gpui_kit::gpui::test]
#[ignore = "needs folders of its own"]
fn asking_in_the_window(cx: &mut TestAppContext) {
    let folder = PathBuf::from(std::env::var("HALYARD_TEST").expect("see above"));
    for own in ["XDG_DATA_HOME", "XDG_CONFIG_HOME"] {
        assert!(PathBuf::from(std::env::var(own).unwrap()).starts_with(&folder));
    }
    let cli = folder.join("cli");
    std::fs::write(&cli, CLI).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = folder.join("config/halyard");
    std::fs::create_dir_all(&config).unwrap();
    let agent = format!("[[agent]]\nname = \"claude\"\nkind = \"claude\"\ncommand = {cli:?}\n");
    std::fs::write(config.join("agents.toml"), agent).unwrap();
    let roots = ["api", "web"].map(|name| repository(&folder, name));

    cx.executor().allow_parking();
    let model = cx.update(|cx| {
        gpui_kit::init(cx);
        crate::panels::init_terminal(cx);
        crate::layout::register(cx);
        let model = AppModel::init(cx).unwrap();
        crate::zoom::init(cx);
        crate::updater::init(cx);
        crate::avatars::init(cx);
        crate::fetch::init(cx);
        model
    });
    let mut made = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        made = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = made.unwrap();
    let mut test = Test { workspace, cx };
    let mut scopes = Vec::new();
    for root in &roots {
        let id = test
            .cx
            .update(|_, cx| model.update(cx, |m, cx| m.add_project(root, cx)));
        scopes.push(Scope::Project(id.unwrap()));
        test.run(Duration::from_millis(300));
        test.update(|w, window, cx| w.start_orchestrator(window, cx));
        assert_eq!(test.error(), None);
    }
    let [api, web] = [scopes[0], scopes[1]];
    let dialog = |root: &Path, open: bool| match open {
        true => std::fs::write(root.join("dialog"), "").unwrap(),
        false => std::fs::remove_file(root.join("dialog")).unwrap(),
    };

    // The project shown is the second one.
    test.update(|w, window, cx| {
        w.ask_status(web, window, cx);
        w.ask_status(web, window, cx);
    });
    assert_eq!(
        sent(&roots[1]),
        [nudge::one_line(STATUS_PROMPT)],
        "a double click"
    );
    assert_eq!(test.error(), None);
    test.run(Duration::from_secs(1));
    dialog(&roots[1], true);
    test.run(Duration::from_millis(300));
    test.update(|w, window, cx| w.ask_status(web, window, cx));
    assert!(test.error().unwrap().ends_with("then click Status again."));
    assert_eq!(sent(&roots[1]).len(), 1);

    // Neither can be asked: the first is shown, and nothing quits.
    dialog(&roots[0], true);
    test.run(Duration::from_secs(1));
    test.update(|w, window, cx| {
        w.quit_after = Some([api, web].map(|s| (s, Some(String::new()))).into());
        w.wrap_up_before_quit(window, cx);
    });
    let why = test.stuck();
    assert!(
        why.iter()
            .flatten()
            .all(|w| w.ends_with("then click Try again."))
    );
    assert_eq!(why.iter().flatten().count(), 2);
    let first = [api, web].into_iter().min().unwrap();
    let shown = |test: &mut Test| test.update(|w, _, cx| w.model.read(cx).scope());
    assert_eq!(shown(&mut test), Some(first));

    // Its dialog is answered: it gets the wrap-up, and the other one is shown.
    let second = if first == api { web } else { api };
    let root = |scope| &roots[usize::from(scope == web)];
    dialog(root(first), false);
    test.run(Duration::from_secs(1));
    test.update(|w, window, cx| w.wrap_up_before_quit(window, cx));
    assert_eq!(test.stuck().iter().flatten().count(), 1);
    assert_eq!(shown(&mut test), Some(second));
    let wrap_up = nudge::one_line(orch_runtime::DEFAULT_WRAP_UP);
    assert_eq!(sent(root(first)).last(), Some(&wrap_up));

    // The first is done, but the app waits for the other.
    test.update(|w, _, cx| w.wrap_up_done(first, cx));
    assert_eq!(test.stuck().len(), 1);
    dialog(root(second), false);
    test.run(Duration::from_secs(1));
    // The user types before Return.
    test.update(|w, window, cx| {
        w.wrap_up_before_quit(window, cx);
        w.orchestrator_terms[&second].read(cx).type_bytes(b"x");
    });
    assert!(
        test.stuck()[0]
            .as_ref()
            .unwrap()
            .starts_with("Halyard typed its text")
    );
    test.run(Duration::from_secs(1));
    test.update(|w, window, cx| w.wrap_up_before_quit(window, cx));
    assert!(test.stuck()[0].as_ref().unwrap().contains("unsent text"));
    test.update(|w, _, cx| w.orchestrator_terms[&second].read(cx).type_bytes(b"\x7f"));
    test.run(Duration::from_secs(1));
    test.update(|w, window, cx| w.wrap_up_before_quit(window, cx));
    assert_eq!(test.stuck(), [None]);
    assert_eq!(sent(root(second)).last(), Some(&wrap_up));
}
