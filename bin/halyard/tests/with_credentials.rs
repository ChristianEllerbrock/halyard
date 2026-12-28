//! Workers use credentials through the real `halyard with` and never see a value.
#![cfg(unix)]

use orch_core::bus::EventBus;
use orch_core::model::*;
use orch_core::store::Store;
use orch_runtime::credentials::{FieldInput, MASK};
use orch_runtime::{NewTask, Runtime};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const HALYARD: &str = env!("CARGO_BIN_EXE_halyard");
const PASSWORD: &str = "t0p-s3cret&more";
const WAIT: Duration = Duration::from_secs(30);

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git").arg("-C").arg(dir).args(args).status();
    assert!(ok.unwrap().success());
}

/// A runtime with a database file, a project, and an agent that runs `body` (`$H` is halyard)
/// and reports what it printed, as an AI would.
async fn setup(tag: &str, body: &str) -> (Dir, Arc<Runtime>, ProjectId) {
    let dir = std::env::temp_dir().join(format!("halyard-with-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "T"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let agent = dir.join("agent");
    let script = format!(
        r#"#!/bin/sh
H="{HALYARD}"
echo '{{"type":"system","subtype":"init","session_id":"s","model":"fake"}}'
run() {{ {body}
}}
OUT=$(run 2>&1 | tr '\n' '|' | sed 's/"/\\"/g')
echo "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"$OUT\"}}]}}}}"
echo "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"$OUT\"}}"
"#
    );
    fs::write(&agent, script).unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
    let rt = Runtime::new(
        Arc::new(Store::open(&dir.join("test.db")).unwrap()),
        EventBus::default(),
        vec![AgentSpec {
            name: "ai".into(),
            kind: AgentKind::Claude,
            command: agent.to_string_lossy().into(),
            mode: AgentMode::Headless,
            extra_args: vec![],
            auto_approve: true,
            description: String::new(),
        }],
    );
    rt.serve_credentials().await.unwrap();
    let p = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "demo".into(),
            root: repo,
            orchestrator_agent: "ai".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    (Dir(dir), rt, p.id)
}

fn staging(password: Option<&str>) -> Vec<FieldInput> {
    [
        ("APP_USER", Some("anna"), false),
        ("APP_PASS", password, true),
    ]
    .map(|(name, value, hidden)| FieldInput {
        name: name.into(),
        hidden,
        value: value.map(|v| v.to_string().into()),
    })
    .into()
}

fn start(rt: &Arc<Runtime>, p: ProjectId) -> TaskId {
    start_in(rt, p, None)
}

/// A task of `p`, made in `workspace` or in the project on its own.
fn start_in(rt: &Arc<Runtime>, p: ProjectId, workspace: Option<WorkspaceId>) -> TaskId {
    let t = rt
        .create_task(
            p,
            NewTask {
                title: "log in".into(),
                description: "Log in.".into(),
                agent: "ai".into(),
                mode: None,
                depends_on: vec![],
                model: None,
                difficulty: None,
                workspace,
                note: None,
                held: false,
            },
        )
        .unwrap();
    rt.start_ready(p).unwrap();
    t.id
}

/// Nothing Halyard wrote to its data folder contains the password.
fn assert_not_saved(dir: &Dir) {
    for f in fs::read_dir(&dir.0).unwrap().flatten() {
        if f.file_name().to_string_lossy().starts_with("test.db") {
            let bytes = fs::read(f.path()).unwrap();
            let found = bytes
                .windows(PASSWORD.len())
                .any(|w| w == PASSWORD.as_bytes());
            assert!(!found, "{:?}", f.path());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_waits_for_the_values_and_never_sees_them() {
    let body = r#"
"$H" with staging -- sh -c 'echo "user=$APP_USER pass=$APP_PASS"; echo "err $APP_PASS" >&2; [ "$APP_PASS" = "t0p-s3cret&more" ] && echo right; echo "token=$HALYARD_CREDENTIALS_TOKEN"; exit 7'
echo "exit=$?"
echo "outside=$APP_PASS"
"$H" with nope -- true; echo "nope=$?""#;
    let (dir, rt, p) = setup("wait", body).await;
    rt.save_credential_set(p, None, "staging", staging(None))
        .unwrap();
    assert!(!rt.credential_sets(p)[0].entered());
    let id = start(&rt, p);
    // The request shows up; the task goes on once the user entered the values.
    let until = std::time::Instant::now() + WAIT;
    while rt.credential_request(id).is_none() {
        assert!(std::time::Instant::now() < until, "no request");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        rt.credential_request(id),
        Some((p.into(), "staging".into()))
    );
    rt.save_credential_set(p, Some("staging"), "staging", staging(Some(PASSWORD)))
        .unwrap();
    assert_eq!(rt.credential_request(id), None);
    let t = rt.wait_for(&[id], WAIT).await.unwrap().remove(0);
    let out = t.result.unwrap();
    for part in [
        format!("user=anna pass={MASK}"),
        format!("err {MASK}"),
        "right".into(),
        "token=|".into(),
        "exit=7".into(),
        "outside=|".into(),
        "there is no credential set".into(),
        "nope=1".into(),
    ] {
        assert!(out.contains(&part), "{part} missing in: {out}");
    }
    assert!(!out.contains(PASSWORD));
    assert_not_saved(&dir);

    // An unchanged field keeps its value; forgetting drops it.
    rt.save_credential_set(p, Some("staging"), "stage2", staging(None))
        .unwrap();
    assert!(rt.credential_sets(p)[0].entered());
    rt.forget_credentials(p, "stage2");
    assert!(!rt.credential_sets(p)[0].entered());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_that_gets_out_is_neither_saved_nor_merged() {
    // A worker that got hold of the value by a detour, and wrote it to a file.
    let body = r#"
"$H" with staging -- sh -c 'printf %s "$APP_PASS" > login.txt'
echo "it is $(cat login.txt)""#;
    let (dir, rt, p) = setup("leak", body).await;
    rt.save_credential_set(p, None, "staging", staging(Some(PASSWORD)))
        .unwrap();
    let id = start(&rt, p);
    let t = rt.wait_for(&[id], WAIT).await.unwrap().remove(0);
    let out = t.result.clone().unwrap();
    assert!(
        out.contains("login.txt") && out.contains(&format!("it is {MASK}")),
        "{out}"
    );
    assert_not_saved(&dir);
    let wt = t.worktree.unwrap();
    let log = Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["log", "--all", "-p"])
        .output();
    assert!(!String::from_utf8_lossy(&log.unwrap().stdout).contains(PASSWORD));
    let err = rt.merge_task(id).unwrap_err().to_string();
    assert!(err.contains("login.txt"), "{err}");
    // Also when the agent committed it.
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-qm", "x"]);
    assert!(rt.merge_task(id).is_err());
    // A message with the value is stopped before an AI reads it.
    let err = rt.send_message(id, format!("use {PASSWORD}")).unwrap_err();
    assert!(!err.to_string().contains(PASSWORD));
    // Removed in a later commit, it would still be in the merged history.
    git(&wt, &["rm", "-q", "login.txt"]);
    git(&wt, &["commit", "-qm", "y"]);
    let err = rt.merge_task(id).unwrap_err().to_string();
    assert!(err.contains("its commits"), "{err}");
    git(&wt, &["reset", "-q", "--hard", "main"]);
    fs::write(wt.join("fine.txt"), "x").unwrap();
    rt.merge_task(id).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_uses_the_sets_of_where_it_was_made() {
    let body = r#"
"$H" with staging -- sh -c 'echo "user=$APP_USER pass=$APP_PASS"'
"$H" with common -- sh -c 'echo "common=$APP_PASS"'; echo "exit=$?""#;
    let (dir, rt, p) = setup("shared", body).await;
    let other = dir.0.join("other");
    fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    let other = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "other".into(),
            root: other,
            orchestrator_agent: "ai".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap()
        .id;
    let workspace = |projects| Workspace {
        id: WorkspaceId::new(),
        name: "both".into(),
        projects,
        orchestrator_agent: "ai".into(),
        created_at: chrono::Utc::now(),
    };
    let mut w = rt.save_workspace(workspace(vec![other])).unwrap();
    // One the repository is not in: nobody gets its sets here. (Only old data has a
    // repository in two, so it is written as is.)
    let far = workspace(vec![other]);
    rt.store().upsert_workspace(&far).unwrap();
    rt.save_credential_set(far.id, None, "far", staging(Some("faraway")))
        .unwrap();
    let mut of_workspace = staging(Some("shared-pw"));
    of_workspace[0].value = Some("ben".to_string().into());
    rt.save_credential_set(w.id, None, "staging", of_workspace)
        .unwrap();
    rt.save_credential_set(w.id, None, "common", staging(None))
        .unwrap();
    rt.save_credential_set(p, None, "staging", staging(Some(PASSWORD)))
        .unwrap();

    // In a project of its own: that one's sets only, none of the others'.
    let id = start(&rt, p);
    let out = rt.wait_for(&[id], WAIT).await.unwrap().remove(0);
    let out = out.result.unwrap();
    assert!(out.contains(&format!("user=anna pass={MASK}")), "{out}");
    assert!(out.contains("(there is: staging)"), "{out}");

    // Part of a project with several: that one's sets only, also for a task made before or
    // without it. The missing one is asked for there.
    w.projects = vec![other, p];
    rt.save_workspace(w.clone()).unwrap();
    let id = start_in(&rt, p, Some(w.id));
    let shared = |name: &str| (Scope::from(w.id), name.to_string());
    let until = std::time::Instant::now() + WAIT;
    while rt.credential_request(id).is_none() {
        assert!(std::time::Instant::now() < until, "no request");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(rt.credential_request(id), Some(shared("common")));
    rt.save_credential_set(w.id, Some("common"), "common", staging(Some("common-pw")))
        .unwrap();
    let t = rt.wait_for(&[id], WAIT).await.unwrap().remove(0);
    let out = t.result.unwrap();
    assert!(out.contains(&format!("user=ben pass={MASK}")), "{out}");
    assert!(out.contains(&format!("common={MASK}|exit=0")), "{out}");
    // A value of the workspace is caught like one of the project.
    let err = rt.send_message(id, "use common-pw".into()).unwrap_err();
    assert!(err.to_string().contains("credentials"), "{err}");

    // A worker that waits, and whose repository leaves, waits for the set of the same name
    // that the repository has from then on, without a value.
    rt.forget_credentials(w.id, "common");
    let id = start_in(&rt, p, Some(w.id));
    let until = std::time::Instant::now() + WAIT;
    while rt.credential_request(id).is_none() {
        assert!(std::time::Instant::now() < until, "no request");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.projects = vec![other];
    let id_w = w.id;
    rt.save_workspace(w).unwrap();
    let own = |name: &str| (Scope::from(p), name.to_string());
    let until = std::time::Instant::now() + WAIT;
    while rt.credential_request(id).is_none_or(|r| r.0 != p.into()) {
        assert!(std::time::Instant::now() < until, "no request");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(rt.credential_request(id), Some(own("common")));
    assert!(rt.credential_sets(p).iter().all(|s| !s.entered()));
    rt.cancel_task(id).unwrap();
    rt.wait_for(&[id], WAIT).await.unwrap();
    // Deleting the workspace deletes its sets.
    rt.remove_workspace(id_w).unwrap();
    assert!(rt.credential_sets(id_w).is_empty());
    assert_not_saved(&dir);
}

#[test]
fn works_only_in_a_task() {
    let out = Command::new(HALYARD)
        .args(["with", "staging", "--", "true"])
        .env_remove("HALYARD_CREDENTIALS_ADDR")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("only in a task"));
}
