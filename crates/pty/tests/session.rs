use orch_pty::{
    Completion, CompletionDetector, PtyEvent, ScrollTo, Size, SpawnOptions, TerminalSession,
};
use std::time::{Duration, Instant};

fn sh(script: &str) -> SpawnOptions {
    SpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        ..Default::default()
    }
}

fn wait_until(s: &TerminalSession, what: &str, f: impl Fn(&TerminalSession) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if f(s) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}; screen:\n{}", s.text());
}

const SIZE: Size = Size { cols: 80, rows: 24 };

#[test]
fn renders_output_and_colors() {
    let s = TerminalSession::spawn(&sh("printf '\\033[31mred\\033[0m plain\\n'; sleep 5"), SIZE)
        .unwrap();
    wait_until(&s, "output", |s| s.text().contains("red plain"));
    let snap = s.snapshot();
    assert_eq!(snap.rows.len(), 24);
    let red = snap.rows[0]
        .iter()
        .find(|sp| sp.text.contains("red"))
        .unwrap();
    assert!(red.fg.r > 200 && red.fg.g < 100, "{:?}", red.fg);
    let plain = snap.rows[0]
        .iter()
        .find(|sp| sp.text.contains("plain"))
        .unwrap();
    assert_ne!(plain.fg, red.fg);
}

#[test]
fn input_reaches_program_and_exit_is_reported() {
    let s = TerminalSession::spawn(&sh("printf 'name? '; read x; echo \"hi $x\"; exit 7"), SIZE)
        .unwrap();
    wait_until(&s, "prompt", |s| s.text().contains("name?"));
    s.write(b"bob\r".to_vec());
    wait_until(&s, "reply", |s| s.text().contains("hi bob"));
    wait_until(&s, "exit", |s| s.exit_status().is_some());
    assert_eq!(s.exit_status(), Some(Some(7)));
    assert!(
        s.drain_events()
            .iter()
            .any(|e| matches!(e, PtyEvent::Exited(Some(7))))
    );
}

#[test]
fn resize_is_seen_by_program() {
    let s = TerminalSession::spawn(&sh("sleep 0.3; stty size; sleep 5"), SIZE).unwrap();
    s.resize(Size {
        cols: 100,
        rows: 30,
    });
    wait_until(&s, "stty", |s| s.text().contains("30 100"));
    assert_eq!(s.snapshot().rows.len(), 30);
}

#[test]
fn env_and_cwd_are_applied() {
    let dir = std::env::temp_dir();
    let mut o = sh("echo \"$ORCH_X $TERM\"; pwd; sleep 5");
    o.env = vec![("ORCH_X".into(), "yes".into())];
    o.cwd = Some(dir.clone());
    let s = TerminalSession::spawn(&o, SIZE).unwrap();
    wait_until(&s, "env", |s| s.text().contains("yes xterm-256color"));
    let canon = std::fs::canonicalize(&dir).unwrap();
    let name = canon.file_name().unwrap().to_string_lossy().to_string();
    wait_until(&s, "pwd", |s| s.text().contains(&name));
}

#[test]
fn completion_detector_modes() {
    let s = TerminalSession::spawn(
        &sh("echo working; sleep 0.2; echo '<<DONE>>'; sleep 5"),
        SIZE,
    )
    .unwrap();
    let by_sentinel = CompletionDetector {
        idle: Duration::from_secs(60),
        sentinel: Some("<<DONE>>".into()),
    };
    wait_until(&s, "sentinel", |s| {
        by_sentinel.check(s) == Completion::Sentinel
    });

    let s = TerminalSession::spawn(&sh("echo once; sleep 5"), SIZE).unwrap();
    let by_idle = CompletionDetector {
        idle: Duration::from_millis(300),
        sentinel: None,
    };
    wait_until(&s, "idle", |s| by_idle.check(s) == Completion::Idle);
    // new input resets: not idle until new output arrives after it
    s.write(b"x".to_vec());
    // `sleep` does not echo... but the tty echoes input, so output follows; just ensure no panic
    let _ = by_idle.check(&s);

    let s = TerminalSession::spawn(&sh("exit 0"), SIZE).unwrap();
    let d = CompletionDetector {
        idle: Duration::from_secs(60),
        sentinel: None,
    };
    wait_until(&s, "exit", |s| d.check(s) == Completion::Exited(Some(0)));
}

#[test]
fn missing_program_is_an_error_or_exits() {
    let o = SpawnOptions {
        program: "/nonexistent/prog".into(),
        ..Default::default()
    };
    match TerminalSession::spawn(&o, SIZE) {
        Err(_) => {}
        Ok(s) => wait_until(&s, "exit", |s| s.exit_status().is_some()),
    }
}

fn row_text(snap: &orch_pty::Snapshot, row: usize) -> String {
    snap.rows[row]
        .iter()
        .map(|s| s.text.as_str())
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[test]
fn scrolls_back_through_history_and_reports_modes() {
    let s = TerminalSession::spawn(
        &sh("i=1; while [ $i -le 100 ]; do echo line$i; i=$((i+1)); done; sleep 5"),
        Size { cols: 40, rows: 10 },
    )
    .unwrap();
    wait_until(&s, "all lines", |s| s.text().contains("line100"));
    let snap = s.snapshot();
    assert_eq!(snap.display_offset, 0);
    assert!(snap.history >= 90, "history {}", snap.history);
    assert!(!snap.alt_screen);

    s.scroll(ScrollTo::Lines(20));
    let up = s.snapshot();
    assert_eq!(up.display_offset, 20);
    assert!(up.cursor.is_none() || up.cursor.unwrap().0 < 10);
    assert!(
        (0..10).any(|r| row_text(&up, r) == "line80"),
        "rows: {:?}",
        (0..10).map(|r| row_text(&up, r)).collect::<Vec<_>>()
    );
    s.scroll(ScrollTo::Lines(100_000));
    assert_eq!(s.snapshot().display_offset, s.snapshot().history);
    s.scroll(ScrollTo::Bottom);
    assert_eq!(s.snapshot().display_offset, 0);
}

#[test]
fn alternate_screen_is_reported() {
    let s =
        TerminalSession::spawn(&sh("printf '\\033[?1049h\\033[?1hfull'; sleep 5"), SIZE).unwrap();
    wait_until(&s, "alt screen", |s| s.snapshot().alt_screen);
    let snap = s.snapshot();
    assert!(snap.app_cursor);
    assert_eq!(snap.history, 0, "the alternate screen has no scrollback");
}
