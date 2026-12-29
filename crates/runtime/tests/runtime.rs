//! End-to-end runtime tests using fake agent scripts that speak claude's stream-json.

use orch_core::bus::{BusEvent, EventBus};
use orch_core::model::*;
use orch_core::store::Store;
use orch_git::{MergeOutcome, Repo, SwitchTo};
use orch_runtime::credentials::FieldInput;
use orch_runtime::{NewTask, Runtime};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

static N: AtomicU32 = AtomicU32::new(0);

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "orch-rt-{}-{}-{tag}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn git(dir: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn repo() -> PathBuf {
    repo_in(tmpdir("repo"))
}

fn repo_in(d: PathBuf) -> PathBuf {
    fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q", "-b", "main"]);
    git(&d, &["config", "user.email", "t@example.com"]);
    git(&d, &["config", "user.name", "T"]);
    git(&d, &["config", "commit.gpgsign", "false"]);
    fs::write(d.join("README"), "hi\n").unwrap();
    git(&d, &["add", "."]);
    git(&d, &["commit", "-qm", "init"]);
    d
}

/// Write an executable fake CLI. `body` is shell run in the worktree; the script then prints
/// a claude-style stream (init, text, result). `$PROMPT` holds the `-p` argument, `$ALL`
/// every argument.
fn fake_agent(name: &str, body: &str, success: bool) -> AgentSpec {
    let dir = tmpdir("bin");
    let path = dir.join(name);
    let subtype = if success {
        "success"
    } else {
        "error_during_execution"
    };
    let script = format!(
        r#"#!/bin/sh
PROMPT=""; ALL="$*"
while [ $# -gt 0 ]; do case "$1" in -p) PROMPT="$2"; shift 2;; *) shift;; esac; done
echo '{{"type":"system","subtype":"init","session_id":"sess-{name}","model":"fake"}}'
{body}
echo '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"working"}}]}}}}'
echo '{{"type":"result","subtype":"{subtype}","is_error":false,"result":"finished","total_cost_usd":0.5,"usage":{{"input_tokens":1,"output_tokens":2}}}}'
"#
    );
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    AgentSpec {
        name: name.into(),
        kind: AgentKind::Claude,
        command: path.to_string_lossy().into(),
        mode: AgentMode::Headless,
        extra_args: vec![],
        auto_approve: true,
        description: String::new(),
    }
}

fn setup(agents: Vec<AgentSpec>) -> (Arc<Runtime>, Project) {
    let rt = Runtime::new(
        Arc::new(Store::open_in_memory().unwrap()),
        EventBus::default(),
        agents,
    );
    let p = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "demo".into(),
            root: repo(),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    (rt, p)
}

fn new_task(agent: &str, desc: &str, deps: Vec<TaskId>) -> NewTask {
    NewTask {
        title: format!("task {desc}"),
        description: desc.into(),
        agent: agent.into(),
        mode: None,
        depends_on: deps,
        model: None,
        difficulty: None,
        workspace: None,
        note: None,
        held: false,
    }
}

const WAIT: Duration = Duration::from_secs(20);

/// Wait until the task's run has ended altogether: its state settles a little earlier.
async fn wait_until_idle(rt: &Runtime, id: TaskId) {
    for _ in 0..200 {
        if !rt.is_running(id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the run did not end");
}

#[tokio::test(flavor = "multi_thread")]
async fn task_runs_commits_and_merges() {
    let a = fake_agent("writer", r#"echo "$PROMPT" > out.txt"#, true);
    let (rt, p) = setup(vec![a]);
    rt.set_fast_forward(p.id, false).unwrap();
    let t = rt
        .create_task(p.id, new_task("writer", "hello world", vec![]))
        .unwrap();
    assert_eq!(rt.start_ready(p.id).unwrap().len(), 1);

    let done = rt.wait_for(&[t.id], WAIT).await.unwrap();
    let t = &done[0];
    assert_eq!(t.state, TaskState::Review, "error: {:?}", t.error);
    assert_eq!(t.session_id.as_deref(), Some("sess-writer"));
    assert_eq!(t.result.as_deref(), Some("finished"));
    assert_eq!(t.cost_usd, Some(0.5));
    assert!(t.branch.as_deref().unwrap().starts_with("halyard/"));

    // events: user prompt, session, text, result
    let kinds: Vec<_> = rt
        .events(t.id, None)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert!(matches!(&kinds[0], AgentEventKind::UserMessage { text } if text == "hello world"));
    assert!(matches!(
        kinds.last(),
        Some(AgentEventKind::Result { success: true, .. })
    ));

    // agent's change was auto-committed on the task branch; main is untouched; root stays clean
    let diff = rt.diff(t.id).unwrap();
    assert!(diff.contains("+hello world"), "{diff}");
    let stat = rt.diff_stat(t.id).unwrap();
    assert_eq!(stat.len(), 1);
    assert_eq!((stat[0].added, stat[0].removed), (Some(1), Some(0)));
    assert!(!p.root.join("out.txt").exists());
    let repo = Repo::open(&p.root).unwrap();
    assert!(
        repo.status(&p.root).unwrap().is_empty(),
        ".halyard must be excluded"
    );

    let wt = t.worktree.clone().unwrap();
    assert!(matches!(
        rt.merge_task(t.id).unwrap(),
        MergeOutcome::Merged { .. }
    ));
    assert_eq!(
        fs::read_to_string(p.root.join("out.txt")).unwrap(),
        "hello world\n"
    );
    let t = rt.task(t.id).unwrap();
    assert_eq!(t.state, TaskState::Done);
    assert!(t.worktree.is_none());
    assert!(!wt.exists());
    // The branch is gone, but the merge commit keeps the changes viewable.
    assert!(t.merged_commit.is_some());
    let diff = rt.diff(t.id).unwrap();
    assert!(diff.contains("+hello world"), "{diff}");
    let stat = rt.diff_stat(t.id).unwrap();
    assert_eq!(stat.len(), 1);
    assert_eq!((stat[0].added, stat[0].removed), (Some(1), Some(0)));
    // Commits carry the task's number first; the merge names it too.
    assert_eq!(t.number, 1);
    let subject = |rev: &str| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&p.root)
            .args(["log", "-1", "--format=%s", rev])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    assert_eq!(subject("HEAD"), "Merge #1: task hello world");
    assert_eq!(
        subject("HEAD^2"),
        format!("#1 task hello world [halyard task {}]", t.id.short())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_fast_forwards_by_default_and_the_diff_covers_every_commit() {
    let a = fake_agent(
        "writer",
        "for f in one two; do echo $f > $f.txt; git add .; git commit -qm $f; done",
        true,
    );
    let (rt, p) = setup(vec![a]);
    let repo = Repo::open(&p.root).unwrap();
    let before = repo.head_commit().unwrap();
    let t = rt
        .create_task(p.id, new_task("writer", "x", vec![]))
        .unwrap();
    rt.start_task(t.id).unwrap();
    let done = rt.wait_for(&[t.id], WAIT).await.unwrap();
    assert_eq!(done[0].state, TaskState::Review, "{:?}", done[0].error);
    rt.merge_task(t.id).unwrap();

    let out = Command::new("git")
        .arg("-C")
        .arg(&p.root)
        .args(["log", "--format=%s", &format!("{before}..HEAD")])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "two\none\n",
        "no merge commit"
    );
    let t = rt.task(t.id).unwrap();
    assert_eq!(t.merged_from, Some(before));
    assert_eq!(t.merged_commit, Some(repo.head_commit().unwrap()));
    let diff = rt.diff(t.id).unwrap();
    assert!(diff.contains("+one") && diff.contains("+two"), "{diff}");
}

#[test]
fn fast_forward_is_per_project_on_by_default_and_goes_with_the_project() {
    let (rt, p) = setup(vec![]);
    assert!(rt.fast_forward(p.id));
    rt.set_fast_forward(p.id, false).unwrap();
    assert!(!rt.fast_forward(p.id));
    assert!(rt.fast_forward(ProjectId::new()));
    rt.remove_project(p.id, false).unwrap();
    assert!(rt.fast_forward(p.id), "the setting is removed");
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_agent_marks_task_failed_and_retry_works() {
    let bad = fake_agent("bad", "echo oops >&2", false);
    let (rt, p) = setup(vec![bad]);
    let t = rt.create_task(p.id, new_task("bad", "x", vec![])).unwrap();
    rt.start_task(t.id).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Failed);
    assert!(t.error.is_some());
    let r = rt.retry_task(t.id).unwrap();
    assert!(matches!(r.state, TaskState::Running | TaskState::Failed));
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_binary_fails_cleanly() {
    let mut a = fake_agent("ghost", "", true);
    a.command = "/nonexistent/agent-binary".into();
    let (rt, p) = setup(vec![a]);
    let t = rt
        .create_task(p.id, new_task("ghost", "x", vec![]))
        .unwrap();
    rt.start_task(t.id).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Failed);
    assert!(t.error.unwrap().contains("could not start"));
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_without_result_is_failure() {
    let dir = tmpdir("bin");
    let path = dir.join("silent");
    fs::write(&path, "#!/bin/sh\necho 'boom' >&2\nexit 3\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let mut a = fake_agent("silent", "", true);
    a.command = path.to_string_lossy().into();
    let (rt, p) = setup(vec![a]);
    let t = rt
        .create_task(p.id, new_task("silent", "x", vec![]))
        .unwrap();
    rt.start_task(t.id).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Failed);
    let err = t.error.unwrap();
    assert!(
        err.contains("without a result") && err.contains("boom"),
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dependencies_start_after_parent_settles() {
    let a = fake_agent("w", r#"echo "$PROMPT" >> log.txt"#, true);
    let (rt, p) = setup(vec![a]);
    let first = rt.create_task(p.id, new_task("w", "one", vec![])).unwrap();
    let second = rt
        .create_task(p.id, new_task("w", "two", vec![first.id]))
        .unwrap();
    let started = rt.start_ready(p.id).unwrap();
    assert_eq!(
        started.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![first.id]
    );
    let all = rt.wait_for(&[first.id, second.id], WAIT).await.unwrap();
    assert!(
        all.iter().all(|t| t.state == TaskState::Review),
        "{:?}",
        all.iter().map(|t| t.state).collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_kills_running_agent() {
    let slow = fake_agent("slow", "sleep 30", true);
    let (rt, p) = setup(vec![slow]);
    let t = rt.create_task(p.id, new_task("slow", "x", vec![])).unwrap();
    rt.start_task(t.id).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(rt.is_running(t.id));
    let c = rt.cancel_task(t.id).unwrap();
    assert_eq!(c.state, TaskState::Cancelled);
    for _ in 0..50 {
        if !rt.is_running(t.id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!rt.is_running(t.id));
    assert_eq!(rt.task(t.id).unwrap().state, TaskState::Cancelled);
}

#[tokio::test(flavor = "multi_thread")]
async fn follow_up_resumes_session() {
    // The script records its args so we can check --resume was passed.
    let a = fake_agent("echoargs", r#"echo "$@" >> /dev/null"#, true);
    let dir = tmpdir("args");
    let log = dir.join("args.log");
    let path = PathBuf::from(&a.command);
    let orig = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        orig.replacen(
            "PROMPT=\"\"",
            // One line per call, whatever is in the arguments.
            &format!(
                "echo \"$@\" | tr '\\n' ' ' >> {0}\necho >> {0}\nPROMPT=\"\"",
                log.display()
            ),
            1,
        ),
    )
    .unwrap();
    let (rt, p) = setup(vec![a]);
    let t = rt
        .create_task(p.id, new_task("echoargs", "first", vec![]))
        .unwrap();
    rt.start_task(t.id).unwrap();
    rt.wait_for(&[t.id], WAIT).await.unwrap();
    assert!(rt.send_message(t.id, "again".into()).is_ok());
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    // wait_for may return before the second run starts if state was already Review; poll the log
    for _ in 0..100 {
        if fs::read_to_string(&log).unwrap_or_default().lines().count() >= 2
            && rt.task(t.id).unwrap().state == TaskState::Review
            && !rt.is_running(t.id)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let calls = fs::read_to_string(&log).unwrap();
    let second = calls.lines().nth(1).expect("second invocation");
    assert!(second.contains("--resume sess-echoargs"), "{second}");
    // Every run is asked to tell its steps.
    for call in calls.lines() {
        assert!(call.contains("Step 2/5: Run the tests"), "{call}");
    }
    assert_eq!(
        rt.task(t.id).unwrap().cost_usd,
        Some(1.0),
        "costs accumulate"
    );
    // follow-up on a non-review task is rejected
    let other = rt
        .create_task(p.id, new_task("echoargs", "z", vec![]))
        .unwrap();
    assert!(rt.send_message(other.id, "x".into()).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn validation_errors() {
    let (rt, p) = setup(vec![fake_agent("a", "", true)]);
    assert!(rt.create_task(p.id, new_task("nope", "x", vec![])).is_err());
    assert!(
        rt.create_task(ProjectId::new(), new_task("a", "x", vec![]))
            .is_err()
    );
    assert!(
        rt.create_task(p.id, new_task("a", "x", vec![TaskId::new()]))
            .is_err()
    );
    let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    assert!(rt.merge_task(t.id).is_err(), "backlog task cannot merge");
    // Models: claude takes aliases and full names, nothing else.
    let with = |m: &str| NewTask {
        model: Some(m.into()),
        ..new_task("a", "x", vec![])
    };
    let err = rt.create_task(p.id, with("gpt-6")).unwrap_err().to_string();
    assert!(err.contains("opus"), "{err}");
    assert_eq!(
        rt.create_task(p.id, with("opus")).unwrap().model.as_deref(),
        Some("opus")
    );
    let full = rt.create_task(p.id, with("claude-opus-5-5")).unwrap();
    assert_eq!(
        rt.task(full.id).unwrap().model.as_deref(),
        Some("claude-opus-5-5")
    );
    assert_eq!(rt.create_task(p.id, with("  ")).unwrap().model, None);
    // An AI's default model is used when a task names none; a task's own model wins.
    assert!(rt.set_default_model("a", Some("gpt-6")).is_err());
    rt.set_default_model("a", Some("sonnet")).unwrap();
    assert_eq!(rt.default_model("a").as_deref(), Some("sonnet"));
    let plain = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    assert_eq!(plain.model.as_deref(), Some("sonnet"));
    assert_eq!(
        rt.create_task(p.id, with("opus")).unwrap().model.as_deref(),
        Some("opus")
    );
    rt.set_default_model("a", None).unwrap();
    assert_eq!(rt.default_model("a"), None);
    assert_eq!(
        rt.create_task(p.id, new_task("a", "x", vec![]))
            .unwrap()
            .model,
        None
    );
    let not_repo = tmpdir("plain");
    assert!(
        rt.add_project(Project {
            id: ProjectId::new(),
            name: "x".into(),
            root: not_repo,
            orchestrator_agent: "a".into(),
            created_at: chrono::Utc::now()
        })
        .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_is_blocked_by_overlapping_uncommitted_changes() {
    let a = fake_agent("writer", r#"echo "$PROMPT" > out.txt"#, true);
    let (rt, p) = setup(vec![a]);
    let t = rt
        .create_task(p.id, new_task("writer", "from task", vec![]))
        .unwrap();
    rt.start_ready(p.id).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Review, "error: {:?}", t.error);
    // .halyard/ is not reported as an uncommitted change
    assert!(rt.uncommitted_files(p.id).unwrap().is_empty());

    // An unrelated uncommitted file does not block; one the task also writes does.
    fs::write(p.root.join("notes.txt"), "mine\n").unwrap();
    fs::write(p.root.join("out.txt"), "user's own\n").unwrap();
    assert_eq!(
        rt.uncommitted_files(p.id).unwrap(),
        vec!["notes.txt".to_string(), "out.txt".to_string()]
    );
    let err = rt.merge_task(t.id).unwrap_err().to_string();
    assert!(
        err.contains("uncommitted changes") && err.contains("out.txt"),
        "{err}"
    );
    assert!(!err.contains("notes.txt"), "{err}");
    assert_eq!(rt.task(t.id).unwrap().state, TaskState::Review);
    assert_eq!(
        fs::read_to_string(p.root.join("out.txt")).unwrap(),
        "user's own\n",
        "the user's file is untouched"
    );

    fs::remove_file(p.root.join("out.txt")).unwrap();
    assert!(matches!(
        rt.merge_task(t.id).unwrap(),
        MergeOutcome::Merged { .. }
    ));
}

/// Two finished, unmerged tasks in one project (their worktrees and branches exist).
async fn project_with_unmerged_tasks() -> (Arc<Runtime>, Project, Vec<Task>) {
    let a = fake_agent("writer", r#"echo "$PROMPT" > out.txt"#, true);
    let (rt, p) = setup(vec![a]);
    let ids: Vec<TaskId> = ["one", "two"]
        .iter()
        .map(|d| {
            rt.create_task(p.id, new_task("writer", d, vec![]))
                .unwrap()
                .id
        })
        .collect();
    rt.start_ready(p.id).unwrap();
    let tasks = rt.wait_for(&ids, WAIT).await.unwrap();
    assert!(tasks.iter().all(|t| t.state == TaskState::Review));
    (rt, p, tasks)
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_project_cleans_its_worktrees_and_branches() {
    let (rt, p, tasks) = project_with_unmerged_tasks().await;
    let mut unmerged = rt.unmerged_branches(p.id).unwrap();
    unmerged.sort();
    assert_eq!(unmerged.len(), 2);
    assert_eq!(unmerged[0].0, "task one");

    let problems = rt.remove_project(p.id, true).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    assert!(rt.unmerged_branches(p.id).is_err(), "the project is gone");
    assert!(rt.task(tasks[0].id).is_err(), "tasks go with the project");
    let repo = Repo::open(&p.root).unwrap();
    for t in &tasks {
        assert!(!t.worktree.as_ref().unwrap().exists());
        assert!(!repo.branch_exists(t.branch.as_ref().unwrap()));
    }
    // The folder and its history stay.
    assert!(p.root.join(".git").exists());
    assert!(!repo.log("HEAD", 1).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_project_without_cleanup_leaves_git_alone() {
    let (rt, p, tasks) = project_with_unmerged_tasks().await;
    assert!(rt.remove_project(p.id, false).unwrap().is_empty());
    assert!(rt.unmerged_branches(p.id).is_err(), "the project is gone");
    let repo = Repo::open(&p.root).unwrap();
    for t in &tasks {
        assert!(t.worktree.as_ref().unwrap().exists());
        assert!(repo.branch_exists(t.branch.as_ref().unwrap()));
    }
}

#[test]
fn auto_merge_is_per_project_on_for_a_new_one_and_goes_with_the_project() {
    let (rt, p) = setup(vec![]);
    assert!(rt.auto_merge(p.id), "on for a new project");
    assert!(!rt.has_settings(p.id), "nothing the user set");
    assert!(
        !rt.auto_merge(ProjectId::new()),
        "other projects are not affected"
    );
    rt.set_auto_merge(p.id, false).unwrap();
    assert!(!rt.auto_merge(p.id));
    let p = rt.add_project(p).unwrap();
    assert!(!rt.auto_merge(p.id), "registered again, it stays off");
    rt.set_auto_merge(p.id, true).unwrap();
    rt.remove_project(p.id, false).unwrap();
    assert!(
        !rt.auto_merge(p.id),
        "the setting is removed with the project"
    );
}

#[test]
fn a_project_from_before_keeps_asking_before_a_merge() {
    let (rt, _) = setup(vec![]);
    let old = Project {
        id: ProjectId::new(),
        name: "old".into(),
        root: repo(),
        orchestrator_agent: "claude".into(),
        created_at: chrono::Utc::now(),
    };
    rt.store().upsert_project(&old).unwrap();
    assert!(!rt.auto_merge(old.id));
    let old = rt.add_project(old).unwrap();
    assert!(!rt.auto_merge(old.id));
}

#[test]
fn a_new_project_with_several_merges_unasked_only_if_all_its_repositories_do() {
    for off in [false, true] {
        let (rt, api) = setup(vec![]);
        let web = add(&rt, "web");
        if off {
            rt.set_auto_merge(api.id, false).unwrap();
        }
        let w = rt
            .save_workspace(Workspace {
                id: WorkspaceId::new(),
                name: "shop".into(),
                projects: vec![api.id, web.id],
                orchestrator_agent: "claude".into(),
                created_at: chrono::Utc::now(),
            })
            .unwrap();
        assert_eq!(rt.auto_merge(w.id), !off);
    }
}

#[test]
fn workers_are_per_project_and_bound_create_task() {
    let (rt, p) = setup(vec![fake_agent("a", "", true), fake_agent("b", "", true)]);
    assert_eq!(rt.workers(p.id), ["a", "b"], "all AIs until narrowed");
    assert_eq!(rt.preferred_worker(p.id), None);
    rt.set_worker(p.id, "b", false).unwrap();
    assert_eq!(rt.workers(p.id), ["a"]);
    let err = rt
        .create_task(p.id, new_task("b", "x", vec![]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Allowed: a"), "{err}");
    assert!(rt.create_task(p.id, new_task("a", "x", vec![])).is_ok());
    assert!(
        rt.set_worker(p.id, "a", false).is_err(),
        "the last AI stays allowed"
    );
    assert!(rt.set_preferred_worker(p.id, Some("b")).is_err());
    rt.set_worker(p.id, "b", true).unwrap();
    assert_eq!(rt.workers(p.id), ["a", "b"]);
    assert_eq!(rt.setting(&format!("project.{}.workers", p.id)), None);
    rt.set_preferred_worker(p.id, Some("b")).unwrap();
    assert_eq!(rt.preferred_worker(p.id).as_deref(), Some("b"));
    // Disallowing the preferred AI clears the preference.
    rt.set_worker(p.id, "b", false).unwrap();
    assert_eq!(rt.preferred_worker(p.id), None);
}

#[test]
fn difficulty_picks_the_model_unless_one_is_named() {
    let (rt, p) = setup(vec![fake_agent("a", "", true)]);
    let task = |d: Option<Difficulty>, m: Option<&str>| {
        rt.create_task(
            p.id,
            NewTask {
                difficulty: d,
                model: m.map(str::to_string),
                ..new_task("a", "x", vec![])
            },
        )
        .unwrap()
    };
    assert!(
        rt.set_difficulty_model("a", Difficulty::Hard, Some("gpt-6"))
            .is_err()
    );
    rt.set_difficulty_model("a", Difficulty::Hard, Some("opus"))
        .unwrap();
    rt.set_difficulty_model("a", Difficulty::Easy, Some("haiku"))
        .unwrap();
    rt.set_default_model("a", Some("sonnet")).unwrap();
    // Not set: the default model.
    let medium = task(Some(Difficulty::Medium), None);
    assert_eq!(medium.model.as_deref(), Some("sonnet"));
    rt.set_difficulty_model("a", Difficulty::Medium, Some("opus"))
        .unwrap();
    let medium = task(Some(Difficulty::Medium), None);
    assert_eq!(medium.model.as_deref(), Some("opus"));
    assert_eq!(
        rt.task(medium.id).unwrap().difficulty,
        Some(Difficulty::Medium),
        "stored"
    );
    let hard = task(Some(Difficulty::Hard), None);
    assert_eq!(hard.model.as_deref(), Some("opus"));
    assert_eq!(
        rt.task(hard.id).unwrap().difficulty,
        Some(Difficulty::Hard),
        "stored"
    );
    assert_eq!(
        task(Some(Difficulty::Easy), None).model.as_deref(),
        Some("haiku")
    );
    assert_eq!(task(None, None).model.as_deref(), Some("sonnet"));
    assert_eq!(
        task(Some(Difficulty::Easy), Some("opus")).model.as_deref(),
        Some("opus"),
        "a named model wins"
    );
    rt.set_difficulty_model("a", Difficulty::Easy, None)
        .unwrap();
    assert_eq!(
        task(Some(Difficulty::Easy), None).model.as_deref(),
        Some("sonnet"),
        "falls back to the default model"
    );
}

#[test]
fn handoff_and_open_work_reach_the_next_session() {
    let (rt, p) = setup(vec![fake_agent("a", "", true)]);
    assert_eq!(rt.session_context(p.id), None, "nothing to hand over yet");
    assert!(
        rt.save_handoff(p.id, "   ").is_err(),
        "an empty note is refused"
    );
    let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    let ctx = rt.session_context(p.id).unwrap();
    assert!(
        ctx.contains(&format!("- #{} task x: not started (a)", t.number)),
        "{ctx}"
    );
    rt.save_handoff(p.id, "Did X. Next: Y.").unwrap();
    assert_eq!(rt.handoff(p.id).unwrap().note, "Did X. Next: Y.");
    let ctx = rt.session_context(p.id).unwrap();
    assert!(
        ctx.starts_with("Handoff from the last session (saved "),
        "{ctx}"
    );
    assert!(
        ctx.contains("Did X. Next: Y.\n\nOpen work Halyard knows of:"),
        "{ctx}"
    );
    rt.cancel_task(t.id).unwrap();
    assert!(
        !rt.session_context(p.id).unwrap().contains("Open work"),
        "cancelled work is not open"
    );
    // The wrap-up request: the default until the project has its own.
    assert_eq!(rt.wrap_up_prompt(p.id), orch_runtime::DEFAULT_WRAP_UP);
    rt.set_wrap_up_prompt(p.id, Some("Just save a handoff."))
        .unwrap();
    assert_eq!(rt.wrap_up_prompt(p.id), "Just save a handoff.");
    rt.set_wrap_up_prompt(p.id, Some("  ")).unwrap();
    assert_eq!(rt.wrap_up_prompt(p.id), orch_runtime::DEFAULT_WRAP_UP);
    rt.save_handoff(p.id, "again").unwrap();
    rt.remove_project(p.id, false).unwrap();
    assert_eq!(rt.handoff(p.id), None, "goes with the project");
}

/// A project of its own with one repository, in a folder of the same name.
fn add(rt: &Runtime, name: &str) -> Project {
    rt.add_project(Project {
        id: ProjectId::new(),
        name: name.into(),
        root: repo_in(tmpdir("in").join(name)),
        orchestrator_agent: "claude".into(),
        created_at: chrono::Utc::now(),
    })
    .unwrap()
}

/// A runtime with two repositories, "api" and "web", in the project with several "shop".
fn shop(agents: Vec<AgentSpec>) -> (Arc<Runtime>, Project, Project, Workspace) {
    let rt = Runtime::new(
        Arc::new(Store::open_in_memory().unwrap()),
        EventBus::default(),
        agents,
    );
    let (api, web) = (add(&rt, "api"), add(&rt, "web"));
    let w = rt
        .save_workspace(Workspace {
            id: WorkspaceId::new(),
            name: " shop ".into(),
            projects: vec![api.id, web.id, api.id],
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    (rt, api, web, w)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_waits_for_the_merge_of_one_in_another_repository() {
    let a = fake_agent("a", r#"printf '%s' "$PROMPT" > out.txt"#, true);
    let (rt, api, web, w) = shop(vec![a]);
    assert_eq!(w.name, "shop");
    assert_eq!(w.projects, [api.id, web.id], "each project once, in order");
    let ws = |desc: &str, deps| NewTask {
        workspace: Some(w.id),
        note: None,
        held: false,
        ..new_task("a", desc, deps)
    };
    let back = rt.create_task(api.id, ws("endpoint", vec![])).unwrap();
    let front = rt.create_task(web.id, ws("form", vec![back.id])).unwrap();
    let held = NewTask {
        held: true,
        ..ws("later", vec![back.id])
    };
    let held = rt.create_task(web.id, held).unwrap();
    assert_eq!((back.number, front.number), (1, 1), "numbers stay per repo");
    rt.start_ready(api.id).unwrap();
    rt.start_ready(web.id).unwrap();
    rt.wait_for(&[back.id], WAIT).await.unwrap();
    // In review is enough inside one repository, not across two.
    assert!(rt.start_ready(web.id).unwrap().is_empty());
    assert_eq!(rt.task(front.id).unwrap().state, TaskState::Backlog);
    // The task it waits for cannot be taken away.
    let err = rt.remove_project(api.id, false).unwrap_err().to_string();
    assert!(err.contains("task form"), "{err}");

    // The merge starts it.
    rt.merge_task(back.id).unwrap();
    let front = rt.wait_for(&[front.id], WAIT).await.unwrap().remove(0);
    assert_eq!(front.state, TaskState::Review, "{:?}", front.error);
    assert_eq!(rt.task(held.id).unwrap().state, TaskState::Backlog);
    // Its agent was told where the other repository is, not to change it.
    let prompt = fs::read_to_string(front.worktree.unwrap().join("out.txt")).unwrap();
    assert!(
        prompt
            .starts_with("form\n\nYour working directory is a worktree of the repository \"web\""),
        "{prompt}"
    );
    assert!(
        prompt.contains(&format!("- api: {}", api.root.display())),
        "{prompt}"
    );
    assert!(!prompt.contains("- web:"), "{prompt}");
}

#[test]
fn projects_without_a_common_workspace_cannot_depend_on_each_other() {
    let (rt, api, web, w) = shop(vec![fake_agent("a", "", true)]);
    let back = rt.create_task(api.id, new_task("a", "x", vec![])).unwrap();
    rt.remove_workspace(w.id).unwrap();
    assert!(rt.workspaces().is_empty());
    assert!(
        rt.create_task(web.id, new_task("a", "y", vec![back.id]))
            .is_err()
    );
}

#[test]
fn a_workspace_hands_over_all_its_repositories() {
    let (rt, api, web, w) = shop(vec![fake_agent("a", "", true)]);
    rt.create_task(api.id, new_task("a", "x", vec![])).unwrap();
    rt.create_task(web.id, new_task("a", "y", vec![])).unwrap();
    let open = rt.open_work(w.id);
    assert_eq!(
        open,
        [
            "api #1 task x: not started (a)",
            "web #1 task y: not started (a)"
        ]
    );
    // Its note and wrap-up request are its own.
    rt.save_handoff(w.id, "Both done.").unwrap();
    assert_eq!(rt.handoff(api.id), None);
    assert_eq!(
        rt.wrap_up_prompt(w.id),
        orch_runtime::DEFAULT_WORKSPACE_WRAP_UP
    );
    // It goes on without a removed project, and goes with its last one.
    rt.remove_project(api.id, false).unwrap();
    assert_eq!(rt.workspace(w.id).unwrap().projects, [web.id]);
    rt.remove_project(web.id, false).unwrap();
    assert!(rt.workspaces().is_empty());
    assert_eq!(rt.handoff(w.id), None);
    let err = rt.save_handoff(w.id, "late").unwrap_err().to_string();
    assert!(err.contains("removed"), "{err}");
}

/// A task of each repository of `shop`, run to review.
async fn reviewed_in_both(rt: &Arc<Runtime>, api: &Project, web: &Project) -> Vec<Task> {
    let mut tasks = Vec::new();
    for p in [api, web] {
        let t = rt
            .create_task(p.id, new_task("writer", "out", vec![]))
            .unwrap();
        rt.start_task(t.id).unwrap();
        tasks.push(rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0));
    }
    assert!(tasks.iter().all(|t| t.state == TaskState::Review));
    tasks
}

fn writer() -> AgentSpec {
    fake_agent("writer", r#"echo "$PROMPT" > out.txt"#, true)
}

/// Whether the task's worktree and branch are both still there.
fn in_git(p: &Project, t: &Task) -> bool {
    let branch = Repo::open(&p.root)
        .unwrap()
        .branch_exists(t.branch.as_ref().unwrap());
    let worktree = t.worktree.as_ref().unwrap().exists();
    assert_eq!(branch, worktree);
    branch
}

#[test]
fn removing_a_project_with_several_removes_all_its_repositories() {
    let (rt, api, web, w) = shop(three_agents());
    let other = add(&rt, "docs");
    set_everything(&rt, w.id.into(), true, "shop");
    set_everything(&rt, api.id.into(), false, "api");
    set_everything(&rt, other.id.into(), false, "docs");
    let kept = stored(&rt, other.id);
    let t = in_workspace(&rt, api.id, w.id, "a");
    let u = in_workspace(&rt, web.id, w.id, "a");
    let mine = rt
        .create_task(other.id, new_task("a", "z", vec![]))
        .unwrap();
    let mut events = rt.bus().subscribe();

    assert!(rt.remove_with_repositories(w.id, false).unwrap().is_empty());
    for p in [&api, &web] {
        assert!(rt.project(p.id).is_err());
        assert!(stored(&rt, p.id).iter().all(Option::is_none));
        assert!(p.root.join(".git").exists() && p.root.join("README").exists());
    }
    assert!(rt.task(t.id).is_err() && rt.task(u.id).is_err());
    assert!(rt.workspaces().is_empty());
    assert!(stored(&rt, w.id).iter().all(Option::is_none));
    assert_eq!(rt.handoff(w.id), None);
    assert!(rt.credential_sets(w.id).is_empty());
    assert_eq!(stored(&rt, other.id), kept);
    assert!(rt.task(mine.id).is_ok());
    // None of them became a project of its own on the way.
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(
                event,
                BusEvent::ProjectChanged(_) | BusEvent::WorkspaceChanged(_)
            ),
            "{event:?}"
        );
    }
}

#[test]
fn dependencies_between_its_repositories_do_not_keep_a_project() {
    let (rt, api, web, w) = shop(three_agents());
    let back = in_workspace(&rt, api.id, w.id, "a");
    let front = rt
        .create_task(
            web.id,
            NewTask {
                workspace: Some(w.id),
                ..new_task("a", "form", vec![back.id])
            },
        )
        .unwrap();
    // And the other way round.
    rt.create_task(
        api.id,
        NewTask {
            workspace: Some(w.id),
            ..new_task("a", "types", vec![front.id])
        },
    )
    .unwrap();
    rt.remove_with_repositories(w.id, false).unwrap();
    assert!(rt.store().list_projects().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_task_in_any_repository_keeps_all_of_them() {
    let slow = fake_agent("slow", "sleep 30", true);
    let (rt, api, web, w) = shop(vec![writer(), slow]);
    let done = reviewed_in_both(&rt, &api, &web).await;
    rt.save_handoff(w.id, "note").unwrap();
    let busy = rt
        .create_task(web.id, new_task("slow", "busy", vec![]))
        .unwrap();
    rt.start_task(busy.id).unwrap();

    let err = rt
        .remove_with_repositories(w.id, true)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("still running") && err.contains("task busy"),
        "{err}"
    );
    assert_eq!(rt.workspace(w.id).unwrap().projects, [api.id, web.id]);
    assert_eq!(rt.handoff(w.id).unwrap().note, "note");
    for (p, t) in [&api, &web].into_iter().zip(&done) {
        assert!(rt.task(t.id).is_ok());
        assert!(in_git(p, t));
    }
    rt.cancel_task(busy.id).unwrap();
}

#[test]
fn a_task_elsewhere_that_waits_keeps_the_whole_project() {
    let (rt, api, web, w) = shop(three_agents());
    let docs = add(&rt, "docs");
    let projects = vec![api.id, web.id, docs.id];
    rt.save_workspace(Workspace {
        projects,
        ..w.clone()
    })
    .unwrap();
    let back = in_workspace(&rt, web.id, w.id, "a");
    let waits = rt
        .create_task(
            docs.id,
            NewTask {
                workspace: Some(w.id),
                ..new_task("a", "guide", vec![back.id])
            },
        )
        .unwrap();
    // Its repository leaves the project; the task still waits.
    rt.save_workspace(w.clone()).unwrap();

    let err = rt
        .remove_with_repositories(w.id, false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("task guide"), "{err}");
    assert!(rt.project(api.id).is_ok() && rt.project(web.id).is_ok());
    assert!(rt.task(back.id).is_ok() && rt.workspace(w.id).is_some());

    rt.cancel_task(waits.id).unwrap();
    rt.remove_with_repositories(w.id, false).unwrap();
    assert_eq!(rt.store().list_projects().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_project_with_several_cleans_up_in_all_repositories() {
    let (rt, api, web, w) = shop(vec![writer()]);
    let tasks = reviewed_in_both(&rt, &api, &web).await;
    let problems = rt.remove_with_repositories(w.id, true).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    for (p, t) in [&api, &web].into_iter().zip(&tasks) {
        assert!(!in_git(p, t));
        assert!(p.root.join(".git").exists());
    }
}

#[test]
fn what_cleanup_could_not_do_names_the_repository() {
    let (rt, _, web, w) = shop(three_agents());
    fs::remove_dir_all(web.root.join(".git")).unwrap();
    let problems = rt.remove_with_repositories(w.id, true).unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("web: "), "{problems:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_removal_deletes_nothing() {
    let db = tmpdir("db").join("halyard.db");
    let store = Arc::new(Store::open(&db).unwrap());
    let rt = Runtime::new(store, EventBus::default(), vec![writer()]);
    let (api, web) = (add(&rt, "api"), add(&rt, "web"));
    let w = rt.save_workspace(new_workspace(&[&api, &web])).unwrap();
    let tasks = reviewed_in_both(&rt, &api, &web).await;
    rt.save_handoff(w.id, "note").unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail BEFORE DELETE ON projects WHEN OLD.name = 'web'
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    assert!(rt.remove_with_repositories(w.id, true).is_err());
    assert_eq!(rt.workspace(w.id).unwrap().projects, [api.id, web.id]);
    assert_eq!(rt.handoff(w.id).unwrap().note, "note");
    for (p, t) in [&api, &web].into_iter().zip(&tasks) {
        assert!(rt.task(t.id).is_ok());
        assert!(in_git(p, t));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_of_another_project_stays_when_one_is_removed() {
    let (rt, api, web, w) = shop(vec![writer()]);
    let docs = add(&rt, "docs");
    // As old data can have it: "web" in a second project.
    let old = old_workspace(&rt, &[&web, &docs]);
    assert_eq!(rt.removal_of(&w), (vec![api.id], vec![web.id]));
    let tasks = reviewed_in_both(&rt, &api, &web).await;
    rt.save_handoff(w.id, "note").unwrap();

    rt.remove_with_repositories(w.id, true).unwrap();
    assert!(rt.project(api.id).is_err());
    assert!(!in_git(&api, &tasks[0]));
    assert!(rt.project(web.id).is_ok() && rt.task(tasks[1].id).is_ok());
    assert!(in_git(&web, &tasks[1]));
    assert!(rt.workspace(w.id).is_none());
    assert_eq!(rt.handoff(w.id), None);
    assert_eq!(rt.workspace(old.id).unwrap().projects, [web.id, docs.id]);
}

#[test]
fn a_project_left_with_one_repository_can_be_removed() {
    let (rt, api, web, w) = shop(three_agents());
    let projects = vec![web.id];
    rt.save_workspace(Workspace {
        projects,
        ..w.clone()
    })
    .unwrap();
    rt.save_handoff(w.id, "note").unwrap();
    rt.remove_project(web.id, false).unwrap();
    assert!(rt.project(web.id).is_err());
    assert!(rt.workspaces().is_empty());
    assert_eq!(rt.handoff(w.id), None);
    assert!(rt.project(api.id).is_ok(), "it left before");
}

/// The real `agy` over ACP: a task, then a follow-up that continues its session.
/// Needs agy installed and signed in; run with `cargo test -p orch-runtime -- --ignored acp`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn acp_task_and_follow_up_with_real_agy() {
    let agy = AgentSpec {
        name: "agy".into(),
        kind: AgentKind::Agy,
        command: "agy".into(),
        mode: AgentMode::Acp,
        extra_args: vec![],
        auto_approve: true,
        description: String::new(),
    };
    let (rt, p) = setup(vec![agy]);
    let t = rt
        .create_task(
            p.id,
            new_task(
                "agy",
                "Create a file hello.txt containing exactly: hi",
                vec![],
            ),
        )
        .unwrap();
    assert_eq!(t.mode, AgentMode::Acp);
    rt.start_ready(p.id).unwrap();
    let wait = Duration::from_secs(240);
    let t = rt.wait_for(&[t.id], wait).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Review, "error: {:?}", t.error);
    let wt = t.worktree.clone().unwrap();
    assert_eq!(
        fs::read_to_string(wt.join("hello.txt")).unwrap().trim(),
        "hi"
    );
    let session = t.session_id.clone().expect("session id recorded");
    assert!(t.tokens.unwrap_or(0) > 0);
    let kinds: Vec<_> = rt
        .events(t.id, None)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, AgentEventKind::ToolStart { .. }))
    );
    assert!(
        kinds
            .iter()
            .any(|k| matches!(k, AgentEventKind::Result { success: true, .. }))
    );

    // The follow-up loads the same session, so the agent knows the earlier turn.
    rt.send_message(
        t.id,
        "Append a second line 'there' to the file you just created.".into(),
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = rt.wait_for(&[t.id], wait).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Review, "error: {:?}", t.error);
    assert_eq!(t.session_id.as_deref(), Some(session.as_str()));
    let text = fs::read_to_string(wt.join("hello.txt")).unwrap();
    assert!(
        text.contains("hi") && text.contains("there"),
        "file: {text:?}"
    );
}

/// Credential fields that have a value.
fn fields(names: &[&str]) -> Vec<FieldInput> {
    names
        .iter()
        .map(|n| FieldInput {
            name: n.to_string(),
            hidden: true,
            value: Some("secret-value".to_string().into()),
        })
        .collect()
}

/// Every setting a project can have, as stored.
fn stored(rt: &Runtime, scope: impl Into<Scope>) -> Vec<Option<String>> {
    let scope = scope.into();
    [
        "workers",
        "preferred_worker",
        "auto_merge",
        "research",
        "fast_forward",
        "tell_orchestrator",
        "handoff",
        "handoff_at",
        "wrap_up",
        "credentials",
    ]
    .iter()
    .map(|name| rt.setting(&scope.key(name)))
    .collect()
}

/// Give a project something for every setting.
fn set_everything(rt: &Runtime, scope: Scope, auto_merge: bool, note: &str) {
    rt.set_worker(scope, "c", false).unwrap();
    rt.set_preferred_worker(scope, Some("b")).unwrap();
    rt.set_auto_merge(scope, auto_merge).unwrap();
    rt.set_research(scope, true).unwrap();
    rt.set_fast_forward(scope, false).unwrap();
    rt.set_tell_orchestrator(scope, false).unwrap();
    rt.save_handoff(scope, note).unwrap();
    rt.set_wrap_up_prompt(scope, Some(note)).unwrap();
    rt.save_credential_set(scope, None, "staging", fields(&["TOKEN"]))
        .unwrap();
}

fn three_agents() -> Vec<AgentSpec> {
    ["a", "b", "c"].map(|n| fake_agent(n, "", true)).into()
}

#[test]
fn a_project_that_gains_a_repository_keeps_exactly_its_settings() {
    for on in [true, false] {
        let (rt, _) = setup(three_agents());
        let (base, other) = (add(&rt, "api"), add(&rt, "web"));
        set_everything(&rt, base.id.into(), on, "base");
        set_everything(&rt, other.id.into(), !on, "other");
        rt.set_worker(other.id, "a", false).unwrap();
        rt.save_credential_set(other.id, None, "extra", fields(&["KEY"]))
            .unwrap();
        // The name the user gave it becomes the project's; the repository is its folder.
        let base = rt.rename_project(base.id, " Shop ").unwrap();
        assert_eq!(base.name, "Shop");
        let (before, others) = (stored(&rt, base.id), stored(&rt, other.id));

        let w = rt.grow_project(base.id, &[other.id, other.id]).unwrap();
        assert_eq!(w.name, "Shop");
        assert_eq!(w.projects, [base.id, other.id]);
        assert_eq!(w.orchestrator_agent, base.orchestrator_agent);
        assert_eq!(rt.project(base.id).unwrap().name, "api");
        assert_eq!(stored(&rt, w.id), before);
        assert_eq!(stored(&rt, other.id), others, "its own stay, without a say");
        assert_eq!(rt.auto_merge(w.id), on);
        let sets = rt.credential_sets(w.id);
        assert_eq!(sets.len(), 1);
        assert!(sets[0].entered(), "the values in memory go along");
        // The takeover at start leaves them alone.
        rt.take_over_workspace_settings();
        assert_eq!(stored(&rt, w.id), before);
        let t = in_workspace(&rt, other.id, w.id, "a");
        assert_eq!(rt.merges_unasked(&t), on);
    }
}

#[test]
fn a_failure_while_growing_leaves_nothing_half_done() {
    let db = tmpdir("db").join("halyard.db");
    let store = Arc::new(Store::open(&db).unwrap());
    let rt = Runtime::new(store, EventBus::default(), three_agents());
    let (base, other) = (add(&rt, "api"), add(&rt, "web"));
    set_everything(&rt, base.id.into(), true, "base");
    let base = rt.rename_project(base.id, "Shop").unwrap();
    let before = stored(&rt, base.id);
    // The last of the writes fails.
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail BEFORE INSERT ON settings WHEN NEW.key LIKE 'workspace.%'
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    let err = rt.grow_project(base.id, &[other.id]).unwrap_err();
    assert!(err.to_string().contains("were not added"), "{err}");
    assert!(rt.workspaces().is_empty());
    assert_eq!(rt.project(base.id).unwrap().name, "Shop", "not renamed");
    assert_eq!(stored(&rt, base.id), before);
    assert!(rt.credential_sets(base.id)[0].entered(), "values stay");
}

#[test]
fn a_repository_of_another_project_cannot_be_added() {
    let (rt, api, _, w) = shop(vec![]);
    let (blog, docs) = (add(&rt, "blog"), add(&rt, "docs"));
    let err = rt.grow_project(blog.id, &[docs.id, api.id]).unwrap_err();
    assert!(
        err.to_string()
            .contains("api already belongs to the project shop"),
        "{err}"
    );
    assert_eq!(rt.workspaces().len(), 1);
    assert_eq!(rt.workspace(w.id).unwrap().projects.len(), 2);
    assert!(rt.grow_project(blog.id, &[blog.id]).is_err());
    assert!(rt.rename_project(blog.id, "  ").is_err());
    assert_eq!(rt.project(blog.id).unwrap().name, "blog");
}

/// A repository that leaves starts with a copy of the settings, but never merges unasked,
/// whatever it had of its own before.
#[test]
fn a_repository_that_leaves_starts_with_auto_merge_off() {
    for split in [false, true] {
        let (rt, api, web, mut w) = shop(three_agents());
        rt.set_auto_merge(api.id, true).unwrap();
        set_everything(&rt, w.id.into(), true, "shop");
        let shop = stored(&rt, w.id);
        let left = if split {
            rt.remove_workspace(w.id).unwrap();
            assert!(stored(&rt, w.id).iter().all(Option::is_none));
            vec![api.id, web.id]
        } else {
            w.projects = vec![web.id];
            rt.save_workspace(w.clone()).unwrap();
            assert_eq!(stored(&rt, w.id), shop, "the project goes on as it was");
            vec![api.id]
        };
        for repo in left {
            assert!(!rt.auto_merge(repo), "split: {split}");
            let mut expected = shop.clone();
            expected[2] = None;
            assert_eq!(stored(&rt, repo), expected, "split: {split}");
            let sets = rt.credential_sets(repo);
            assert_eq!(sets[0].name, "staging");
            assert!(!sets[0].entered(), "names only");
        }
    }
}

/// Halyard's end cannot be played within one test process, so the run is handed to an owner
/// that does not exist.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_cut_off_by_the_end_of_halyard_can_be_retried() {
    let agent = fake_agent("a", "[ -f once ] || { touch once; sleep 30; }", true);
    let db = tmpdir("db").join("halyard.db");
    let locks = db.with_file_name("run");
    let start = |agent: &AgentSpec| {
        let store = Arc::new(Store::open(&db).unwrap());
        Runtime::new(store, EventBus::default(), vec![agent.clone()])
    };
    let first = start(&agent);
    assert!(first.recover(&locks).unwrap().is_empty());
    let p = first
        .add_project(Project {
            id: ProjectId::new(),
            name: "demo".into(),
            root: repo(),
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    let t = first.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    first.start_task(t.id).unwrap();
    let mut run = None;
    for _ in 0..100 {
        run = first
            .store()
            .run(t.id)
            .unwrap()
            .filter(|r| r.agent.is_some());
        let worktree = first.task(t.id).unwrap().worktree.unwrap();
        if run.is_some() && worktree.join("once").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut run = run.expect("the agent's process is recorded");
    let (pid, _) = run.agent.clone().unwrap();
    let alive = || {
        let ps = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&ps.stdout).trim().to_string();
        !stat.is_empty() && !stat.starts_with('Z')
    };

    // Another Halyard leaves a running one's task alone.
    let second = start(&agent);
    assert!(second.recover(&locks).unwrap().is_empty());
    assert_eq!(second.task(t.id).unwrap().state, TaskState::Running);
    assert!(alive());

    run.owner = "gone".into();
    second.store().set_run(t.id, &run).unwrap();
    let cut = second.recover(&locks).unwrap();
    assert_eq!(cut.iter().map(|t| t.id).collect::<Vec<_>>(), [t.id]);
    let task = second.task(t.id).unwrap();
    assert_eq!(task.state, TaskState::Failed);
    assert_eq!(task.error.as_deref(), Some(orch_runtime::INTERRUPTED));
    assert!(!alive(), "the agent that outlived Halyard is stopped");
    assert!(second.recover(&locks).unwrap().is_empty());

    second.retry_task(t.id).unwrap();
    for _ in 0..200 {
        if second.task(t.id).unwrap().state != TaskState::Running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(second.task(t.id).unwrap().state, TaskState::Review);
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_stops_the_agents_and_marks_their_tasks() {
    let (rt, p) = setup(vec![fake_agent("slow", "sleep 30", true)]);
    let t = rt.create_task(p.id, new_task("slow", "x", vec![])).unwrap();
    rt.start_task(t.id).unwrap();
    let mut agent = None;
    for _ in 0..100 {
        agent = rt.store().run(t.id).unwrap().and_then(|r| r.agent);
        if agent.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (pid, _) = agent.expect("the agent's process is recorded");
    rt.shut_down();
    let ps = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&ps.stdout).trim().to_string();
    assert!(
        stat.is_empty() || stat.starts_with('Z'),
        "still runs: {stat}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let task = rt.task(t.id).unwrap();
    assert_eq!(task.state, TaskState::Failed);
    assert_eq!(task.error.as_deref(), Some(orch_runtime::INTERRUPTED));
    assert!(!rt.is_running(t.id));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_waits_until_the_orchestrator_makes_it_a_task() {
    let (rt, p) = setup(vec![fake_agent("a", "echo x > out.txt", true)]);
    let note = |title: &str, text: &str| Note {
        kind: NoteKind::Bug,
        title: title.into(),
        text: text.into(),
    };
    assert!(rt.add_note(p.id, note("  ", "x")).is_err(), "needs a title");
    let n = rt
        .add_note(p.id, note("Login\n fails", " after a reset "))
        .unwrap();
    assert_eq!((n.number, n.title.as_str()), (1, "Login fails"));

    // Nothing starts it: not a finished task, not a direct start, retry or cancel.
    assert!(rt.start_ready(p.id).unwrap().is_empty());
    assert!(rt.start_task(n.id).is_err());
    assert!(rt.retry_task(n.id).is_err());
    assert!(rt.cancel_task(n.id).is_err());
    let context = rt.session_context(p.id).unwrap();
    assert!(context.contains("- #1 (bug): Login fails"), "{context}");

    let n = rt
        .edit_note(n.id, note("Login fails", "after a password reset"))
        .unwrap();
    let new = NewTask {
        note: Some(n.id),
        held: false,
        ..new_task("a", "Brief for the worker", vec![])
    };
    let t = rt.create_task(p.id, new.clone()).unwrap();
    assert_eq!((t.id, t.number, t.state), (n.id, 1, TaskState::Backlog));
    assert_eq!(t.description, "Brief for the worker");
    // The user's words stay with it, also in the database.
    let stored = rt.task(t.id).unwrap();
    assert_eq!(stored.note.unwrap().text, "after a password reset");
    assert!(rt.open_notes(p.id).is_empty());

    // It is a task now: no second one from it, and the user cannot change it as a note.
    assert!(rt.create_task(p.id, new).is_err());
    assert!(rt.edit_note(n.id, note("x", "")).is_err());
    assert!(rt.delete_note(n.id).is_err());
    assert_eq!(rt.start_ready(p.id).unwrap().len(), 1);

    let gone = rt.add_note(p.id, note("Second", "")).unwrap();
    assert_eq!(gone.number, 2);
    rt.delete_note(gone.id).unwrap();
    assert!(rt.task(gone.id).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_keep_the_branch_they_were_planned_on() {
    let a = fake_agent("writer", r#"echo "$PROMPT" > out.txt"#, true);
    let (rt, p) = setup(vec![a]);
    let home = rt.branches(p.id).unwrap().current.unwrap();
    let t = rt
        .create_task(p.id, new_task("writer", "for home", vec![]))
        .unwrap();
    assert_eq!(t.base.as_deref(), Some(home.as_str()));

    // The user switches before the task starts, and the new branch moves on.
    rt.switch_branch(p.id, &SwitchTo::New("other".into()))
        .unwrap();
    fs::write(p.root.join("other.txt"), "x\n").unwrap();
    let repo = Repo::open(&p.root).unwrap();
    repo.commit_all(&p.root, "only on other").unwrap();
    rt.start_ready(p.id).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Review, "error: {:?}", t.error);
    assert_eq!(t.base.as_deref(), Some(home.as_str()));
    assert!(!t.worktree.as_ref().unwrap().join("other.txt").exists());
    assert!(rt.diff(t.id).unwrap().contains("out.txt"));

    // Not merged into the wrong branch.
    let err = rt.merge_task(t.id).unwrap_err().to_string();
    assert!(err.contains(&home) && err.contains("other"), "{err}");
    assert_eq!(rt.task(t.id).unwrap().state, TaskState::Review);
    assert!(!p.root.join("out.txt").exists());

    rt.switch_branch(p.id, &SwitchTo::Local(home)).unwrap();
    assert!(matches!(
        rt.merge_task(t.id).unwrap(),
        MergeOutcome::Merged { .. }
    ));
    assert!(p.root.join("out.txt").exists());
    let new = rt
        .create_task(p.id, new_task("writer", "next", vec![]))
        .unwrap();
    assert_ne!(new.base.as_deref(), Some("other"));

    // A task whose branch was deleted falls back to the one checked out.
    rt.switch_branch(p.id, &SwitchTo::Local("other".into()))
        .unwrap();
    git(&p.root, &["branch", "-D", new.base.as_ref().unwrap()]);
    rt.start_ready(p.id).unwrap();
    let new = rt.wait_for(&[new.id], WAIT).await.unwrap().remove(0);
    assert_eq!(new.base.as_deref(), Some("other"));
    rt.merge_task(new.id).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn explains_a_commit_without_a_task() {
    // Writes down what it was asked.
    let a = fake_agent(
        "reader",
        r#"echo "$PROMPT" > "$(dirname "$0")/asked"
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"I will look"},{"type":"tool_use","id":"t","name":"Read","input":{}}]}}'"#,
        true,
    );
    let asked = Path::new(&a.command).with_file_name("asked");
    let (rt, p) = setup(vec![
        a,
        fake_agent("broken", "echo no login >&2; exit 1", true),
    ]);
    let mut live = Vec::new();
    let got = rt
        .clone()
        .explain_commit(p.id, "reader".into(), "HEAD".into(), |t| live.push(t))
        .await
        .unwrap();
    assert_eq!(
        (got.text.as_str(), live),
        ("working", vec!["I will look".into(), "working".into()])
    );
    assert_eq!(got.model.as_deref(), Some("fake"));
    let asked = fs::read_to_string(asked).unwrap();
    assert!(asked.contains("diff --git"), "{asked}");
    assert!(rt.store().list_tasks(p.id).unwrap().is_empty());

    let failed = rt.explain_commit(p.id, "broken".into(), "HEAD".into(), |_| {});
    assert_eq!(failed.await.unwrap_err().to_string(), "no login");
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_a_commit_message_from_what_is_staged() {
    let a = fake_agent(
        "writer",
        r#"echo "$PROMPT" > "$(dirname "$0")/asked""#,
        true,
    );
    let asked = Path::new(&a.command).with_file_name("asked");
    let (rt, p) = setup(vec![a]);
    let write = |amend| {
        rt.clone()
            .write_commit_message(p.id, "writer".into(), amend, "my draft".into())
    };
    assert!(write(false).await.is_err());
    fs::write(p.root.join("staged.txt"), "x\n").unwrap();
    git(&p.root, &["add", "staged.txt"]);
    fs::write(p.root.join("other.txt"), "y\n").unwrap();
    let message = write(false).await.unwrap();
    assert_eq!(message, ("working".to_string(), String::new()));
    let asked = fs::read_to_string(asked).unwrap();
    assert!(asked.contains("staged.txt") && asked.contains("my draft"));
    assert!(!asked.contains("other.txt"));
}

#[test]
fn research_rules_reach_the_orchestrator_of_research_projects_only() {
    let (rt, api, web, shop) = shop(vec![]);
    assert!(!rt.research(web.id), "off until the user turns it on");
    assert_eq!(rt.session_context(web.id), None);
    rt.set_research(web.id, true).unwrap();
    assert_eq!(rt.session_context(api.id), None);

    let alone = rt.session_context(web.id).unwrap();
    assert!(alone.starts_with("This is a research project."), "{alone}");
    // A repository's setting says nothing about the project, and the other way round.
    assert_eq!(rt.session_context(shop.id), None);
    rt.set_research(shop.id, true).unwrap();
    assert_eq!(rt.session_context(api.id), None);
    let joined = rt.session_context(shop.id).unwrap();
    assert!(
        joined.starts_with("Repositories of this research project: api, web."),
        "{joined}"
    );

    // Before the handoff, which refers to work done under these rules.
    rt.save_handoff(web.id, "Half done.").unwrap();
    let ctx = rt.session_context(web.id).unwrap();
    assert!(ctx.find("research project").unwrap() < ctx.find("Handoff from").unwrap());

    rt.set_research(web.id, false).unwrap();
    assert!(
        rt.session_context(web.id)
            .unwrap()
            .starts_with("Handoff from")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn workers_of_a_research_project_get_its_rules() {
    let (rt, p) = setup(vec![fake_agent("a", r#"echo "$ALL" > args.txt"#, true)]);
    for research in [false, true] {
        rt.set_research(p.id, research).unwrap();
        let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
        rt.start_task(t.id).unwrap();
        let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
        let args = fs::read_to_string(t.worktree.unwrap().join("args.txt")).unwrap();
        assert_eq!(args.contains("This is a research project"), research);
        assert!(args.contains("Step 2/5"), "the step lines stay");
    }
    rt.remove_project(p.id, false).unwrap();
    assert!(!rt.research(p.id), "the setting is removed");
}

/// A task of `repo` made in the workspace `w`.
fn in_workspace(rt: &Runtime, repo: ProjectId, w: WorkspaceId, agent: &str) -> Task {
    let new = NewTask {
        workspace: Some(w),
        ..new_task(agent, "x", vec![])
    };
    rt.create_task(repo, new).unwrap()
}

#[test]
fn a_task_follows_the_settings_of_the_project_its_repository_is_in() {
    let (rt, api, web, mut w) = shop(vec![fake_agent("a", "", true)]);
    let (ws, alone) = (Scope::Workspace(w.id), Scope::Project(api.id));
    let t = in_workspace(&rt, api.id, w.id, "a");
    let own = rt.create_task(api.id, new_task("a", "y", vec![])).unwrap();
    assert_eq!(rt.settings_scope(&t), ws);
    assert_eq!(rt.settings_scope(&own), ws, "made before or elsewhere too");
    assert_eq!(rt.home_scope(api.id), ws);
    // The repository is taken out, added again, then the project is split.
    w.projects = vec![web.id];
    rt.save_workspace(w.clone()).unwrap();
    assert_eq!(rt.settings_scope(&t), alone);
    assert_eq!(rt.home_scope(api.id), alone);
    w.projects = vec![web.id, api.id];
    rt.save_workspace(w.clone()).unwrap();
    assert_eq!(rt.settings_scope(&t), ws);
    rt.remove_workspace(w.id).unwrap();
    assert_eq!(rt.settings_scope(&t), alone);
}

#[test]
fn a_repository_in_several_projects_merges_unasked_only_if_all_allow_it() {
    let (rt, api, _, w) = shop(vec![fake_agent("a", "", true)]);
    // Old data: it cannot be made like this any more.
    let other = old_workspace(&rt, &[&api]);
    let made = in_workspace(&rt, api.id, other.id, "a");
    let own = rt.create_task(api.id, new_task("a", "y", vec![])).unwrap();
    assert_eq!(rt.settings_scope(&made), other.id.into());
    assert_eq!(rt.settings_scope(&own), w.id.into(), "the first one");
    for (in_shop, in_other) in [(true, false), (false, true), (true, true), (false, false)] {
        rt.set_auto_merge(api.id, true).unwrap();
        rt.set_auto_merge(w.id, in_shop).unwrap();
        rt.set_auto_merge(other.id, in_other).unwrap();
        assert_eq!(rt.merges_unasked(&made), in_other);
        assert_eq!(rt.merges_unasked(&own), in_shop && in_other);
    }
    assert!(rt.decides_merge(w.id.into(), &own));
    assert!(rt.decides_merge(other.id.into(), &own));
    assert!(!rt.decides_merge(w.id.into(), &made));
}

#[test]
fn create_task_checks_the_ais_of_the_project() {
    let agents = vec![fake_agent("a", "", true), fake_agent("b", "", true)];
    let (rt, api, _, w) = shop(agents);
    rt.set_worker(api.id, "b", false).unwrap();
    rt.set_worker(w.id, "a", false).unwrap();
    let new = |agent: &str, workspace| NewTask {
        workspace,
        ..new_task(agent, "x", vec![])
    };

    // The repository's own setting has no effect.
    for made_in in [Some(w.id), None] {
        assert!(rt.create_task(api.id, new("b", made_in)).is_ok());
        let err = rt.create_task(api.id, new("a", made_in)).unwrap_err();
        assert!(
            err.to_string().contains("this project). Allowed: b"),
            "{err}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_task_runs_and_merges_by_the_workspace_settings() {
    let body = r#"echo "$ALL" > args.txt"#;
    let (rt, api, _, w) = shop(vec![fake_agent("a", body, true)]);
    rt.set_research(w.id, true).unwrap();
    rt.set_fast_forward(api.id, false).unwrap();
    let t = in_workspace(&rt, api.id, w.id, "a");
    rt.start_task(t.id).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    let args = fs::read_to_string(t.worktree.unwrap().join("args.txt")).unwrap();
    assert!(args.contains("This is a research project"), "{args}");
    rt.merge_task(t.id).unwrap();
    // Fast-forwarded: the workspace allows it, whatever the repository says.
    let repo = Repo::open(&api.root).unwrap();
    let head = repo.head_commit().unwrap();
    assert_eq!(rt.task(t.id).unwrap().merged_commit, Some(head));
    let parents = Command::new("git")
        .arg("-C")
        .arg(&api.root)
        .args(["rev-list", "--parents", "-n1", "HEAD"])
        .output()
        .unwrap();
    let parents = String::from_utf8(parents.stdout).unwrap();
    assert_eq!(parents.split_whitespace().count(), 2, "no merge commit");
}

#[test]
fn a_note_becomes_a_task_of_the_workspace() {
    let (rt, api, _, w) = shop(vec![fake_agent("a", "", true)]);
    let note = Note {
        kind: NoteKind::Bug,
        title: "Login fails".into(),
        text: String::new(),
    };
    let n = rt.add_note(api.id, note).unwrap();
    let new = NewTask {
        workspace: Some(w.id),
        note: Some(n.id),
        held: false,
        ..new_task("a", "Brief", vec![])
    };
    let t = rt.create_task(api.id, new).unwrap();
    assert_eq!(t.id, n.id);
    let stored = rt.task(t.id).unwrap();
    assert_eq!(stored.workspace_id, Some(w.id));
    assert_eq!(rt.settings_scope(&stored), w.id.into());
}

/// A workspace of `repos` as one from before workspaces had settings: saved, nothing taken
/// over yet.
fn old_workspace(rt: &Runtime, repos: &[&Project]) -> Workspace {
    let w = Workspace {
        id: WorkspaceId::new(),
        name: "old".into(),
        projects: repos.iter().map(|p| p.id).collect(),
        orchestrator_agent: "claude".into(),
        created_at: chrono::Utc::now(),
    };
    rt.store().upsert_workspace(&w).unwrap();
    w
}

/// Three AIs and the projects "api" and "web".
fn two_repos() -> (Arc<Runtime>, Project, Project) {
    let agents = ["a", "b", "c"].map(|n| fake_agent(n, "", true)).into();
    let (rt, api, web, w) = shop(agents);
    rt.remove_workspace(w.id).unwrap();
    (rt, api, web)
}

#[test]
fn a_workspace_takes_over_what_all_its_repositories_agree_on() {
    let (rt, api, web) = two_repos();
    // Only one of them merges on its own, only one is for research, one never fast-forwards.
    rt.set_auto_merge(api.id, true).unwrap();
    rt.set_research(api.id, true).unwrap();
    rt.set_fast_forward(web.id, false).unwrap();
    rt.set_worker(api.id, "c", false).unwrap();
    rt.set_worker(web.id, "a", false).unwrap();
    rt.set_preferred_worker(api.id, Some("b")).unwrap();
    rt.set_preferred_worker(web.id, Some("b")).unwrap();
    let w = old_workspace(&rt, &[&api, &web]);
    rt.take_over_workspace_settings();
    assert!(!rt.auto_merge(w.id));
    assert!(!rt.research(w.id));
    assert!(!rt.fast_forward(w.id));
    assert_eq!(rt.workers(w.id), ["b"]);
    assert_eq!(rt.preferred_worker(w.id).as_deref(), Some("b"));
    // The repositories keep their own.
    assert_eq!(rt.workers(api.id), ["a", "b"]);
    assert!(rt.auto_merge(api.id));

    // All agree now; no AI is allowed in both, and they prefer different ones.
    rt.set_auto_merge(web.id, true).unwrap();
    rt.set_research(web.id, true).unwrap();
    rt.set_fast_forward(web.id, true).unwrap();
    rt.set_worker(api.id, "c", true).unwrap();
    rt.set_worker(api.id, "b", false).unwrap();
    rt.set_worker(api.id, "c", false).unwrap();
    rt.set_worker(web.id, "a", true).unwrap();
    rt.set_worker(web.id, "a", false).unwrap();
    let w = old_workspace(&rt, &[&api, &web]);
    rt.take_over_workspace_settings();
    assert!(rt.auto_merge(w.id));
    assert!(rt.research(w.id));
    assert!(rt.fast_forward(w.id));
    assert_eq!(rt.workers(w.id), ["a"], "those of the first repository");
    assert_eq!(rt.preferred_worker(w.id), None);
}

#[test]
fn settings_are_taken_over_once_and_later_changes_stay() {
    let (rt, api, web) = two_repos();
    for p in [&api, &web] {
        rt.set_auto_merge(p.id, true).unwrap();
    }
    // A new workspace takes them over at once.
    let mut w = rt
        .save_workspace(Workspace {
            id: WorkspaceId::new(),
            name: "new".into(),
            projects: vec![api.id, web.id],
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    assert!(rt.auto_merge(w.id));
    assert_eq!(
        rt.setting(&Scope::from(w.id).key("workers")),
        None,
        "all AIs"
    );

    rt.set_auto_merge(w.id, false).unwrap();
    rt.set_worker(w.id, "c", false).unwrap();
    rt.take_over_workspace_settings();
    w.name = "renamed".into();
    rt.save_workspace(w.clone()).unwrap();
    assert!(!rt.auto_merge(w.id));
    assert_eq!(rt.workers(w.id), ["a", "b"]);

    // A repository added later follows the workspace.
    w.projects = vec![api.id];
    rt.save_workspace(w.clone()).unwrap();
    w.projects = vec![api.id, web.id];
    rt.save_workspace(w.clone()).unwrap();
    assert!(!rt.auto_merge(w.id));

    // Deleting it removes all of its settings.
    rt.set_research(w.id, true).unwrap();
    rt.set_fast_forward(w.id, false).unwrap();
    rt.set_tell_orchestrator(w.id, false).unwrap();
    rt.set_preferred_worker(w.id, Some("a")).unwrap();
    rt.set_auto_merge(w.id, true).unwrap();
    rt.remove_workspace(w.id).unwrap();
    for name in [
        "auto_merge",
        "research",
        "fast_forward",
        "tell_orchestrator",
        "workers",
        "preferred_worker",
        "settings_taken_over",
    ] {
        assert_eq!(rt.setting(&Scope::from(w.id).key(name)), None, "{name}");
    }
}

#[test]
fn a_workspace_takes_over_the_names_of_credential_sets() {
    let (rt, api, web) = two_repos();
    let save = |scope: Scope, set: &str, vars: &[&str]| {
        rt.save_credential_set(scope, None, set, fields(vars))
            .unwrap()
    };
    save(api.id.into(), "same", &["USER", "PASS"]);
    save(web.id.into(), "same", &["PASS", "USER"]);
    save(api.id.into(), "staging", &["API_PASS"]);
    save(web.id.into(), "staging", &["WEB_PASS"]);
    save(web.id.into(), "kept", &["OTHER"]);
    let w = old_workspace(&rt, &[&api, &web]);
    save(w.id.into(), "kept", &["MINE"]);
    rt.take_over_workspace_settings();

    let sets: Vec<(String, Vec<String>)> = rt
        .credential_sets(w.id)
        .into_iter()
        .map(|s| (s.name, s.fields.into_iter().map(|f| f.name).collect()))
        .collect();
    let set = |name: &str, vars: &[&str]| {
        let vars = vars.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        (name.to_string(), vars)
    };
    assert_eq!(
        sets,
        [
            set("kept", &["MINE"]),
            set("kept-web", &["OTHER"]),
            set("same", &["USER", "PASS"]),
            set("staging", &["API_PASS"]),
            set("staging-web", &["WEB_PASS"]),
        ]
    );
    // No value was copied; the repositories keep their sets.
    let copied = rt.credential_sets(w.id);
    assert!(
        copied
            .iter()
            .filter(|s| s.name != "kept")
            .all(|s| !s.entered())
    );
    assert_eq!(rt.credential_sets(web.id).len(), 3);
}

/// The project "shop" after "web" was removed from it again: a workspace holding "api" alone,
/// with its own settings, while "api" has old hidden ones that say something else.
fn shrunk(rt: &Runtime, auto_merge: bool) -> (Project, Workspace) {
    let (api, web) = (add(rt, "api"), add(rt, "web"));
    let mut w = rt.grow_project(api.id, &[web.id]).unwrap();
    w.name = "shop".into();
    w.projects = vec![api.id];
    let w = rt.save_workspace(w).unwrap();
    set_everything(rt, api.id.into(), !auto_merge, "hidden");
    set_everything(rt, w.id.into(), auto_merge, "shop");
    rt.save_credential_set(w.id, None, "of-shop", fields(&["SHOP_KEY"]))
        .unwrap();
    (rt.project(api.id).unwrap(), w)
}

fn new_workspace(projects: &[&Project]) -> Workspace {
    Workspace {
        id: WorkspaceId::new(),
        name: "both".into(),
        projects: projects.iter().map(|p| p.id).collect(),
        orchestrator_agent: "claude".into(),
        created_at: chrono::Utc::now(),
    }
}

/// How a shrunk project joins others.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Join {
    /// "New project".
    New,
    /// "Add repository…" on a project with one repository.
    Grow,
    /// "Add repository…" on a project with several.
    Add,
}

/// The other side of a join: "blog", for [`Join::Add`] already a project with "docs".
fn target(rt: &Runtime, how: Join, auto_merge: bool) -> (Project, Option<Workspace>) {
    let blog = add(rt, "blog");
    rt.set_auto_merge(blog.id, auto_merge).unwrap();
    let w = (how == Join::Add).then(|| {
        let docs = add(rt, "docs");
        rt.grow_project(blog.id, &[docs.id]).unwrap()
    });
    (blog, w)
}

fn join(
    rt: &Runtime,
    how: Join,
    blog: &Project,
    w: Option<&Workspace>,
    api: &Project,
) -> anyhow::Result<Workspace> {
    match how {
        Join::New => rt.save_workspace(new_workspace(&[api, blog])),
        Join::Grow => rt.grow_project(blog.id, &[api.id]),
        Join::Add => {
            let mut w = w.unwrap().clone();
            w.projects.push(api.id);
            rt.save_workspace(w)
        }
    }
}

#[test]
fn a_project_left_with_one_repository_joins_others_and_is_dissolved() {
    for how in [Join::New, Join::Grow, Join::Add] {
        for (solo_on, blog_on) in [(true, true), (true, false), (false, true)] {
            let case = format!("{how:?}, {solo_on} {blog_on}");
            let (rt, _) = setup(three_agents());
            let (api, solo) = shrunk(&rt, solo_on);
            assert_eq!(rt.own_scopes(api.id), [Scope::from(solo.id)], "{case}");
            let t = in_workspace(&rt, api.id, solo.id, "a");
            let (blog, w) = target(&rt, how, blog_on);
            let before = w.as_ref().map(|w| stored(&rt, w.id));

            let joined = join(&rt, how, &blog, w.as_ref(), &api).unwrap();
            assert!(joined.projects.contains(&api.id), "{case}");
            assert!(rt.workspace(solo.id).is_none(), "{case}");
            assert!(stored(&rt, solo.id).iter().all(Option::is_none), "{case}");
            let marker = Scope::from(solo.id).key("settings_taken_over");
            assert_eq!(rt.setting(&marker), None, "{case}");
            assert!(rt.credential_sets(solo.id).is_empty(), "{case}");
            // The task stays and follows the new project, though it names the old one.
            let t = rt.task(t.id).unwrap();
            assert_eq!(t.workspace_id, Some(solo.id), "{case}");
            assert_eq!(rt.settings_scope(&t), joined.id.into(), "{case}");
            // The values entered for the old project stay, with the repository.
            let sets = rt.credential_sets(api.id);
            let of_shop = sets.iter().find(|s| s.name == "of-shop").expect(&case);
            assert!(of_shop.entered(), "{case}");
            assert!(sets.iter().any(|s| s.name == "staging"), "{case}");

            let on = match how {
                Join::New => solo_on && blog_on,
                // The settings of the project that gains a repository stay.
                Join::Grow | Join::Add => blog_on,
            };
            assert_eq!(rt.auto_merge(joined.id), on, "{case}");
            assert_eq!(rt.merges_unasked(&t), on, "{case}");
            if how == Join::New {
                // Taken over from what applied: the old project's, not the hidden ones.
                let names: Vec<String> = rt
                    .credential_sets(joined.id)
                    .into_iter()
                    .map(|s| s.name)
                    .collect();
                assert_eq!(names, ["of-shop", "staging"], "{case}");
                assert!(!rt.research(joined.id), "blog is not for research");
                assert_eq!(rt.workers(joined.id), ["a", "b"], "{case}");
            } else if let Some(before) = before {
                assert_eq!(stored(&rt, joined.id), before, "{case}");
            }
        }
    }
}

#[test]
fn a_new_project_takes_over_from_the_one_repository_project_not_its_repository() {
    let (rt, _) = setup(three_agents());
    let (api, solo) = shrunk(&rt, true);
    let blog = add(&rt, "blog");
    set_everything(&rt, blog.id.into(), true, "blog");
    // The repository's own hidden ones say no to both.
    rt.set_research(api.id, false).unwrap();
    rt.set_fast_forward(api.id, true).unwrap();
    rt.set_worker(solo.id, "c", true).unwrap();
    rt.set_worker(solo.id, "a", false).unwrap();
    let w = rt.save_workspace(new_workspace(&[&api, &blog])).unwrap();
    assert!(rt.auto_merge(w.id));
    assert!(rt.research(w.id));
    assert!(!rt.fast_forward(w.id));
    assert_eq!(rt.workers(w.id), ["b"]);
}

#[test]
fn a_failing_join_leaves_everything_as_it_was() {
    for how in [Join::New, Join::Grow, Join::Add] {
        let db = tmpdir("db").join("halyard.db");
        let store = Arc::new(Store::open(&db).unwrap());
        let rt = Runtime::new(store, EventBus::default(), three_agents());
        let (api, solo) = shrunk(&rt, true);
        let (blog, w) = target(&rt, how, true);
        let workspaces = rt.workspaces();
        let (old, hidden) = (stored(&rt, solo.id), stored(&rt, api.id));
        // Deleting the old project is one of the last writes.
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail BEFORE DELETE ON workspaces
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )
            .unwrap();
        join(&rt, how, &blog, w.as_ref(), &api).unwrap_err();
        assert_eq!(rt.workspaces(), workspaces, "{how:?}");
        assert_eq!(stored(&rt, solo.id), old, "{how:?}");
        assert_eq!(stored(&rt, api.id), hidden, "{how:?}");
        assert_eq!(rt.project(blog.id).unwrap().name, "blog", "{how:?}");
        let sets = rt.credential_sets(solo.id);
        assert!(
            sets.iter().any(|s| s.name == "of-shop" && s.entered()),
            "{how:?}"
        );
    }
}

#[test]
fn a_project_with_one_repository_in_a_workspace_is_not_grown_as_a_bare_repository() {
    let (rt, _) = setup(three_agents());
    let (api, solo) = shrunk(&rt, true);
    let blog = add(&rt, "blog");
    let err = rt.grow_project(api.id, &[blog.id]).unwrap_err();
    assert!(err.to_string().contains("the project shop"), "{err}");
    assert_eq!(rt.workspaces(), [solo]);
}

const PNG: &str = r"\211PNG\r\n\032\n";

/// A runtime with a database on disk, so that pictures are kept, and a project that ignores
/// `Logs/`.
fn setup_keeping(agents: Vec<AgentSpec>) -> (Arc<Runtime>, Project, PathBuf) {
    let db = tmpdir("db").join("halyard.db");
    let store = Arc::new(Store::open(&db).unwrap());
    let rt = Runtime::new(store, EventBus::default(), agents);
    let root = repo();
    fs::write(root.join(".gitignore"), "Logs/\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "ignore"]);
    let p = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "demo".into(),
            root,
            orchestrator_agent: "claude".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    (rt, p, db)
}

/// Makes screenshots and reports them; a follow-up "again" changes one and adds one.
fn photographer() -> AgentSpec {
    let body = r#"
pic() { mkdir -p "$(dirname "$1")"; printf 'PNG_MAGIC%s' "$2" > "$1"; }
report() {
  printf '{"type":"result","subtype":"success","is_error":false,"result":"%s"}\n' "$1"
  exit 0
}
if [ "$PROMPT" = again ]; then
  pic Logs/Seaplane/compare-old.png second
  pic Logs/Seaplane/later.png x
  report "Changed: Logs/Seaplane/compare-old.png and Logs/Seaplane/later.png"
fi
for n in compare-old game-flight close-nose close-tail cockpit-seat unnamed; do
  pic "Logs/Seaplane/$n.png" first
done
pic docs/committed.png x
printf 'text' > Logs/Seaplane/close-notes.png
report "All are in $PWD/Logs/Seaplane/:\nOld and new: compare-old.png\nIn the game: game-flight.png\nThe rest: the other close-* and cockpit-* pictures\nAlso docs/committed.png"
"#
    .replace("PNG_MAGIC", PNG);
    fake_agent("photographer", &body, true)
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_git_does_not_have_outlive_the_worktree() {
    let (rt, p, db) = setup_keeping(vec![photographer()]);
    let t = rt
        .create_task(p.id, new_task("photographer", "shoot", vec![]))
        .unwrap();
    rt.start_task(t.id).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Review, "error: {:?}", t.error);
    let kept = db.with_file_name("kept").join(t.id.to_string());
    assert_eq!(rt.kept_dir(t.id), Some(kept.clone()));
    let files = |dir: &Path| {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let first = [
        "close-nose.png",
        "close-tail.png",
        "cockpit-seat.png",
        "compare-old.png",
        "game-flight.png",
    ];
    // Kept as soon as the task is in review.
    assert_eq!(files(&kept.join("Logs/Seaplane")), first);
    assert!(!kept.join("docs").exists(), "git has that one");

    rt.send_message(t.id, "again".into()).unwrap();
    let t = rt.wait_for(&[t.id], WAIT).await.unwrap().remove(0);
    assert_eq!(t.state, TaskState::Review, "error: {:?}", t.error);
    let wt = t.worktree.clone().unwrap();
    assert!(matches!(
        rt.merge_task(t.id).unwrap(),
        MergeOutcome::Merged { .. }
    ));
    assert!(!wt.exists());
    assert!(p.root.join("docs/committed.png").exists());
    assert_eq!(files(&kept.join("Logs/Seaplane")).len(), 6);
    let read = |name: &str| fs::read(kept.join("Logs/Seaplane").join(name)).unwrap();
    assert!(read("compare-old.png").ends_with(b"second"));
    assert!(read("game-flight.png").ends_with(b"first"));

    // Removing the project removes the copies, also without cleaning up in git.
    rt.remove_project(p.id, false).unwrap();
    assert!(!kept.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn kept_pictures_stay_after_a_cancel_and_go_with_their_task() {
    let (rt, p, db) = setup_keeping(vec![photographer()]);
    let t = rt
        .create_task(p.id, new_task("photographer", "shoot", vec![]))
        .unwrap();
    rt.start_task(t.id).unwrap();
    rt.wait_for(&[t.id], WAIT).await.unwrap();
    rt.cancel_task(t.id).unwrap();
    let base = db.with_file_name("kept");
    let kept = base.join(t.id.to_string());
    let orphan = base.join(TaskId::new().to_string());
    fs::create_dir_all(&orphan).unwrap();
    // The next start.
    let store = Arc::new(Store::open(&db).unwrap());
    let next = Runtime::new(store, EventBus::default(), vec![]);
    next.recover(&db.with_file_name("run")).unwrap();
    assert!(kept.join("Logs/Seaplane/compare-old.png").exists());
    assert!(!orphan.exists());
}

/// A task as `create_task` with `start: false` makes it.
fn held_task(agent: &str, desc: &str, deps: Vec<TaskId>) -> NewTask {
    NewTask {
        held: true,
        ..new_task(agent, desc, deps)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_task_starts_only_when_released() {
    let (rt, p) = setup(vec![
        fake_agent("a", "echo x > out.txt", true),
        fake_agent("fail", "", false),
    ]);
    let held = rt
        .create_task(p.id, held_task("a", "held", vec![]))
        .unwrap();
    let dependent = rt
        .create_task(p.id, new_task("a", "after", vec![held.id]))
        .unwrap();
    let still_held = |rt: &Runtime| {
        let t = rt.task(held.id).unwrap();
        assert!(t.held && t.state == TaskState::Backlog, "{t:?}");
        assert_eq!(rt.task(dependent.id).unwrap().state, TaskState::Backlog);
    };

    // Another is created and started, and finishes.
    let other = rt
        .create_task(p.id, new_task("fail", "other", vec![]))
        .unwrap();
    let started = rt.start_ready(p.id).unwrap();
    assert_eq!(started.iter().map(|t| t.id).collect::<Vec<_>>(), [other.id]);
    still_held(&rt);
    rt.wait_for(&[other.id], WAIT).await.unwrap();
    wait_until_idle(&rt, other.id).await;
    still_held(&rt);
    // And is retried.
    rt.retry_task(other.id).unwrap();
    rt.wait_for(&[other.id], WAIT).await.unwrap();
    wait_until_idle(&rt, other.id).await;
    still_held(&rt);
    let context = rt.session_context(p.id).unwrap();
    assert!(context.contains("#1 task held: held back"), "{context}");
    assert!(context.contains("#2 task after: not started"), "{context}");

    let released = rt.release_task(held.id).unwrap();
    assert!(!released.held);
    assert_eq!(released.state, TaskState::Running);
    let err = rt.release_task(held.id).unwrap_err().to_string();
    assert!(err.contains("only a task in Backlog"), "{err}");
    let done = rt.wait_for(&[held.id], WAIT).await.unwrap().remove(0);
    assert_eq!(done.state, TaskState::Review, "{:?}", done.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_released_task_still_waits_for_its_dependencies() {
    let (rt, p) = setup(vec![fake_agent("a", "echo x > out.txt", true)]);
    let first = rt
        .create_task(p.id, held_task("a", "first", vec![]))
        .unwrap();
    let second = rt
        .create_task(p.id, held_task("a", "second", vec![first.id]))
        .unwrap();
    let released = rt.release_task(second.id).unwrap();
    assert!(!released.held);
    assert_eq!(released.state, TaskState::Backlog);
    assert_eq!(rt.task(first.id).unwrap().state, TaskState::Backlog);

    rt.release_task(first.id).unwrap();
    rt.wait_for(&[first.id], WAIT).await.unwrap();
    let second = rt.wait_for(&[second.id], WAIT).await.unwrap().remove(0);
    assert_eq!(second.state, TaskState::Review, "{:?}", second.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn retrying_a_cancelled_held_task_releases_it() {
    let (rt, p) = setup(vec![fake_agent("a", "echo x > out.txt", true)]);
    let t = rt.create_task(p.id, held_task("a", "x", vec![])).unwrap();
    rt.cancel_task(t.id).unwrap();
    let t = rt.retry_task(t.id).unwrap();
    assert!(!t.held);
    assert_eq!(t.state, TaskState::Running);
    rt.wait_for(&[t.id], WAIT).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hold_is_kept_in_the_database() {
    let db = tmpdir("db").join("halyard.db");
    let open = || {
        Runtime::new(
            Arc::new(Store::open(&db).unwrap()),
            EventBus::default(),
            vec![fake_agent("a", "", true)],
        )
    };
    let id = {
        let rt = open();
        let p = rt
            .add_project(Project {
                id: ProjectId::new(),
                name: "demo".into(),
                root: repo(),
                orchestrator_agent: "claude".into(),
                created_at: chrono::Utc::now(),
            })
            .unwrap();
        rt.create_task(p.id, held_task("a", "x", vec![]))
            .unwrap()
            .id
    };
    let rt = open();
    let t = rt.task(id).unwrap();
    assert!(t.held);
    assert!(rt.start_ready(t.project_id).unwrap().is_empty());
}

// ----- simultaneous starts -----

/// Shell that waits until `file` exists (for half a minute at most, so a failed test leaves
/// no process behind).
fn wait_for_file(file: &Path) -> String {
    format!(
        "i=0; while [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done",
        file.display()
    )
}

/// An agent "a" that appends its prompt to the log and then works until the gate exists.
struct Gated {
    spec: AgentSpec,
    log: PathBuf,
    gate: PathBuf,
}

fn gated() -> Gated {
    let dir = tmpdir("gate");
    let (log, gate) = (dir.join("runs"), dir.join("go"));
    let body = format!(
        "echo \"$PROMPT\" >> '{}'; {}",
        log.display(),
        wait_for_file(&gate)
    );
    Gated {
        spec: fake_agent("a", &body, true),
        log,
        gate,
    }
}

type Call<'a, T> = Box<dyn FnOnce() -> T + Send + 'a>;

/// Run the calls at the same moment, each on its own thread.
fn at_once<T: Send>(calls: Vec<Call<'_, T>>) -> Vec<T> {
    let barrier = std::sync::Barrier::new(calls.len());
    let tokio = tokio::runtime::Handle::current();
    std::thread::scope(|s| {
        let threads: Vec<_> = calls
            .into_iter()
            .map(|call| {
                let (barrier, tokio) = (&barrier, tokio.clone());
                s.spawn(move || {
                    let _runtime = tokio.enter();
                    barrier.wait();
                    call()
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

/// The task's agent was started exactly once and nothing is wrong with the task.
fn assert_started_once(rt: &Runtime, id: TaskId, log: &Path) {
    let t = rt.task(id).unwrap();
    assert_eq!(t.error, None, "{t:?}");
    assert_eq!(t.state, TaskState::Review, "{t:?}");
    let runs = fs::read_to_string(log).unwrap();
    assert_eq!(runs.lines().filter(|l| *l == t.description).count(), 1);
    let prompts = rt
        .events(id, None)
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.kind, AgentEventKind::UserMessage { .. }))
        .count();
    assert_eq!(prompts, 1);
}

const ROUNDS: usize = 5;
const TASKS: usize = 4;
const STARTERS: usize = 8;

#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_start_ready_runs_each_task_once() {
    for _ in 0..ROUNDS {
        let agent = gated();
        let (rt, p) = setup(vec![agent.spec]);
        let ids: Vec<TaskId> = (0..TASKS)
            .map(|i| {
                rt.create_task(p.id, new_task("a", &format!("t{i}"), vec![]))
                    .unwrap()
                    .id
            })
            .collect();
        let calls = (0..STARTERS)
            .map(|_| Box::new(|| rt.start_ready(p.id).unwrap()) as Call<_>)
            .collect();
        let started: Vec<Vec<Task>> = at_once(calls);
        // While the agents still work: finishing would clear a false error again.
        for id in &ids {
            let t = rt.task(*id).unwrap();
            assert_eq!((t.state, t.error), (TaskState::Running, None));
            let lists = started.iter().flatten().filter(|t| t.id == *id).count();
            assert_eq!(lists, 1, "returned as started");
        }
        fs::write(&agent.gate, "").unwrap();
        rt.wait_for(&ids, WAIT).await.unwrap();
        for id in &ids {
            assert_started_once(&rt, *id, &agent.log);
        }
    }
}

/// `release_task` (on held tasks) and `retry_task` (on cancelled ones), one per task, against
/// several `start_ready`.
async fn races_with_start_ready(
    held: bool,
    ask: fn(&Arc<Runtime>, TaskId) -> anyhow::Result<Task>,
) {
    for _ in 0..ROUNDS {
        let agent = gated();
        let (rt, p) = setup(vec![agent.spec]);
        let ids: Vec<TaskId> = (0..TASKS)
            .map(|i| {
                let new = new_task("a", &format!("t{i}"), vec![]);
                let id = rt.create_task(p.id, NewTask { held, ..new }).unwrap().id;
                if !held {
                    rt.cancel_task(id).unwrap();
                }
                id
            })
            .collect();
        let mut calls: Vec<Call<()>> = Vec::new();
        for id in &ids {
            let (rt, p, id) = (&rt, p.id, *id);
            calls.push(Box::new(move || {
                ask(rt, id).unwrap();
            }));
            calls.push(Box::new(move || {
                rt.start_ready(p).unwrap();
            }));
        }
        at_once(calls);
        for id in &ids {
            let t = rt.task(*id).unwrap();
            assert_eq!((t.state, t.error), (TaskState::Running, None));
        }
        fs::write(&agent.gate, "").unwrap();
        rt.wait_for(&ids, WAIT).await.unwrap();
        for id in &ids {
            assert_started_once(&rt, *id, &agent.log);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn release_task_racing_start_ready_runs_the_task_once() {
    races_with_start_ready(true, |rt, id| rt.release_task(id)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_task_racing_start_ready_runs_the_task_once() {
    races_with_start_ready(false, |rt, id| rt.retry_task(id)).await;
}

/// Makes the first new worktree of the repository stop in the middle of `git worktree add`:
/// `entered` appears, and git goes on once `go` exists.
fn stop_first_checkout(root: &Path) -> (PathBuf, PathBuf) {
    let dir = tmpdir("hook");
    let (entered, go) = (dir.join("entered"), dir.join("go"));
    let hook = root.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = format!(
        "#!/bin/sh\nif mkdir '{}' 2>/dev/null; then {}; fi\n",
        entered.display(),
        wait_for_file(&go)
    );
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    (entered, go)
}

/// `start_task` on its own thread, returned once it is stopped in git.
async fn start_stopped_in_git(
    rt: &Arc<Runtime>,
    root: &Path,
    id: TaskId,
) -> (std::thread::JoinHandle<anyhow::Result<Task>>, PathBuf) {
    let (entered, go) = stop_first_checkout(root);
    let (rt, tokio) = (rt.clone(), tokio::runtime::Handle::current());
    let start = std::thread::spawn(move || {
        let _runtime = tokio.enter();
        rt.start_task(id)
    });
    for _ in 0..400 {
        if entered.exists() {
            return (start, go);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("git was not reached");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_being_started_is_left_alone_and_others_start_meanwhile() {
    let agent = gated();
    let (rt, p) = setup(vec![agent.spec]);
    let t = rt.create_task(p.id, new_task("a", "slow", vec![])).unwrap();
    let (start, go) = start_stopped_in_git(&rt, &p.root, t.id).await;

    assert!(rt.start_ready(p.id).unwrap().is_empty());
    let err = rt.start_task(t.id).unwrap_err().to_string();
    assert!(err.contains("already being started"), "{err}");
    assert_eq!(rt.task(t.id).unwrap(), t, "untouched");
    let other = rt
        .create_task(p.id, new_task("a", "quick", vec![]))
        .unwrap();
    let started = rt.start_ready(p.id).unwrap();
    assert_eq!(started.iter().map(|t| t.id).collect::<Vec<_>>(), [other.id]);

    fs::write(go, "").unwrap();
    assert_eq!(start.join().unwrap().unwrap().state, TaskState::Running);
    fs::write(&agent.gate, "").unwrap();
    rt.wait_for(&[t.id, other.id], WAIT).await.unwrap();
    assert_started_once(&rt, t.id, &agent.log);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_cancelled_while_it_starts_can_be_retried() {
    let agent = gated();
    fs::write(&agent.gate, "").unwrap();
    let (rt, p) = setup(vec![agent.spec]);
    let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    let (start, go) = start_stopped_in_git(&rt, &p.root, t.id).await;
    rt.cancel_task(t.id).unwrap();
    fs::write(go, "").unwrap();
    assert!(start.join().unwrap().is_err());
    let t = rt.task(t.id).unwrap();
    assert_eq!((t.state, &t.error), (TaskState::Cancelled, &None));
    assert!(!rt.is_running(t.id));
    assert!(t.worktree.as_ref().is_some_and(|w| w.exists()), "{t:?}");
    assert!(!agent.log.exists(), "no agent ran");

    rt.retry_task(t.id).unwrap();
    rt.wait_for(&[t.id], WAIT).await.unwrap();
    assert_started_once(&rt, t.id, &agent.log);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_and_retry_while_a_task_starts_leave_it_running() {
    let agent = gated();
    let (rt, p) = setup(vec![agent.spec]);
    let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    let (start, go) = start_stopped_in_git(&rt, &p.root, t.id).await;
    rt.cancel_task(t.id).unwrap();
    rt.retry_task(t.id).unwrap();
    fs::write(go, "").unwrap();
    start.join().unwrap().unwrap();
    fs::write(&agent.gate, "").unwrap();
    rt.wait_for(&[t.id], WAIT).await.unwrap();
    // The cancel is not left over for the run that started after it.
    assert_started_once(&rt, t.id, &agent.log);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_fails_is_recorded_and_can_be_repeated() {
    let agent = gated();
    fs::write(&agent.gate, "").unwrap();
    let spec = agent.spec.clone();
    let (rt, p) = setup(vec![agent.spec]);
    let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    let fails = |cause: &str| {
        let err = rt.start_task(t.id).unwrap_err().to_string();
        assert!(err.contains(cause), "{err}");
        assert!(rt.start_ready(p.id).unwrap().is_empty());
        let t = rt.task(t.id).unwrap();
        assert_eq!(t.state, TaskState::Backlog);
        let error = t.error.unwrap();
        assert!(error.starts_with("could not start: "), "{error}");
        assert!(error.contains(cause), "{error}");
    };
    // The agent is not set up any more.
    rt.set_agents(vec![]);
    fails("agent");
    // git cannot make the task's branch.
    rt.set_agents(vec![spec]);
    let branch = format!("halyard/{}", t.id.short());
    git(&p.root, &["branch", &branch]);
    fails("already exists");

    git(&p.root, &["branch", "-D", &branch]);
    assert_eq!(rt.start_ready(p.id).unwrap().len(), 1);
    rt.wait_for(&[t.id], WAIT).await.unwrap();
    assert_started_once(&rt, t.id, &agent.log);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_start_leaves_the_running_task_alone() {
    let agent = gated();
    let (rt, p) = setup(vec![agent.spec]);
    let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
    rt.start_task(t.id).unwrap();
    // The agent's process is recorded and its first events are in once it works.
    for _ in 0..400 {
        if agent.log.exists() && rt.events(t.id, None).unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let before = (rt.task(t.id).unwrap(), rt.store().run(t.id).unwrap());
    let events = rt.events(t.id, None).unwrap().len();

    let err = rt.start_task(t.id).unwrap_err().to_string();
    assert!(err.contains("is running"), "{err}");
    assert!(rt.send_message(t.id, "more".into()).is_err());
    let after = (rt.task(t.id).unwrap(), rt.store().run(t.id).unwrap());
    assert_eq!(format!("{after:?}"), format!("{before:?}"));
    assert_eq!(rt.events(t.id, None).unwrap().len(), events);

    fs::write(&agent.gate, "").unwrap();
    rt.wait_for(&[t.id], WAIT).await.unwrap();
    assert_started_once(&rt, t.id, &agent.log);
}

#[tokio::test(flavor = "multi_thread")]
async fn of_simultaneous_follow_ups_one_is_sent() {
    for _ in 0..ROUNDS {
        let agent = gated();
        fs::write(&agent.gate, "").unwrap();
        let (rt, p) = setup(vec![agent.spec]);
        let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
        rt.start_task(t.id).unwrap();
        rt.wait_for(&[t.id], WAIT).await.unwrap();
        wait_until_idle(&rt, t.id).await;
        fs::remove_file(&agent.gate).unwrap();

        let calls = (0..STARTERS)
            .map(|_| Box::new(|| rt.send_message(t.id, "more".into())) as Call<_>)
            .collect();
        let sent: Vec<anyhow::Result<Task>> = at_once(calls);
        assert_eq!(sent.iter().filter(|r| r.is_ok()).count(), 1, "{sent:?}");
        let t = rt.task(t.id).unwrap();
        assert_eq!((t.state, t.error), (TaskState::Running, None));
        fs::write(&agent.gate, "").unwrap();
        rt.wait_for(&[t.id], WAIT).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_right_as_a_task_starts_stops_its_agent() {
    for _ in 0..30 {
        let agent = gated();
        let (rt, p) = setup(vec![agent.spec]);
        let t = rt.create_task(p.id, new_task("a", "x", vec![])).unwrap();
        let mut changes = rt.bus().subscribe();
        let canceller = {
            let rt = rt.clone();
            std::thread::spawn(move || {
                loop {
                    if let BusEvent::TaskChanged(t) = changes.blocking_recv().unwrap()
                        && t.state == TaskState::Running
                    {
                        rt.cancel_task(t.id).unwrap();
                        return;
                    }
                }
            })
        };
        rt.start_task(t.id).unwrap();
        canceller.join().unwrap();
        // Both calls returned: nothing is left that the cancel missed.
        assert!(!rt.is_running(t.id));
    }
}
