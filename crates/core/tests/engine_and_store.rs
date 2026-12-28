//! Tests for the store and the task state machine.

use chrono::{TimeZone, Utc};
use orch_core::model::*;
use orch_core::store::{Store, StoreError};
use orch_core::task_engine::{TaskAction, apply, dependency_met, next_state};
use std::path::PathBuf;

fn project() -> Project {
    Project {
        id: ProjectId::new(),
        name: "demo".into(),
        root: PathBuf::from("/tmp/demo"),
        orchestrator_agent: "claude".into(),
        created_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    }
}

fn task(p: &Project) -> Task {
    let now = Utc::now();
    Task {
        id: TaskId::new(),
        project_id: p.id,
        number: 0,
        difficulty: None,
        workspace_id: None,
        note: None,
        title: "t".into(),
        description: "do it".into(),
        agent: "grok".into(),
        mode: AgentMode::Headless,
        state: TaskState::Backlog,
        branch: None,
        worktree: None,
        session_id: None,
        depends_on: vec![],
        result: None,
        error: None,
        cost_usd: None,
        tokens: None,
        merged_commit: None,
        merged_from: None,
        held: false,
        base: None,
        model: Some("opus".into()),
        created_at: now,
        updated_at: now,
    }
}

// ---------- state machine ----------

#[test]
fn legal_transitions() {
    use TaskAction::*;
    use TaskState::*;
    let ok = [
        (Backlog, Start, Running),
        (Review, Start, Running),
        (
            Running,
            Complete {
                result: None,
                cost_usd: None,
                tokens: None,
            },
            Review,
        ),
        (Running, Fail { error: "x".into() }, Failed),
        (Backlog, Cancel, Cancelled),
        (Running, Cancel, Cancelled),
        (Review, Cancel, Cancelled),
        (Review, Merge, Done),
        (Failed, Retry, Backlog),
        (Cancelled, Retry, Backlog),
    ];
    for (from, action, to) in ok {
        assert_eq!(next_state(from, &action), Ok(to), "{from:?} {action:?}");
    }
}

#[test]
fn illegal_transitions_are_rejected() {
    use TaskAction::*;
    use TaskState::*;
    let all_states = [Backlog, Running, Review, Done, Failed, Cancelled];
    let actions = [
        Start,
        Complete {
            result: None,
            cost_usd: None,
            tokens: None,
        },
        Fail { error: "e".into() },
        Cancel,
        Merge,
        Retry,
    ];
    let mut legal = 0;
    for s in all_states {
        for a in &actions {
            match next_state(s, a) {
                Ok(_) => legal += 1,
                Err(e) => {
                    assert_eq!(e.from, s);
                    assert_eq!(e.action, a.name());
                }
            }
        }
    }
    assert_eq!(legal, 10, "exactly the 10 documented transitions are legal");
    // Done is terminal for everything.
    for a in &actions {
        assert!(next_state(Done, a).is_err());
    }
}

#[test]
fn apply_updates_fields_and_is_atomic_on_error() {
    let p = project();
    let mut t = task(&p);
    let t0 = Utc::now();
    apply(&mut t, TaskAction::Start, t0).unwrap();
    assert_eq!(t.state, TaskState::Running);
    assert_eq!(t.updated_at, t0);

    apply(
        &mut t,
        TaskAction::Fail {
            error: "boom".into(),
        },
        t0,
    )
    .unwrap();
    assert_eq!(t.error.as_deref(), Some("boom"));

    apply(&mut t, TaskAction::Retry, t0).unwrap();
    assert_eq!(t.error, None);
    apply(&mut t, TaskAction::Start, t0).unwrap();
    apply(
        &mut t,
        TaskAction::Complete {
            result: Some("ok".into()),
            cost_usd: Some(0.5),
            tokens: Some(42),
        },
        t0,
    )
    .unwrap();
    assert_eq!(t.state, TaskState::Review);
    assert_eq!(t.result.as_deref(), Some("ok"));
    assert_eq!(t.cost_usd, Some(0.5));
    assert_eq!(t.tokens, Some(42));

    let before = t.clone();
    assert!(apply(&mut t, TaskAction::Retry, Utc::now()).is_err());
    assert_eq!(t, before, "task unchanged on illegal action");
}

#[test]
fn state_helpers() {
    assert!(TaskState::Review.is_settled());
    assert!(!TaskState::Review.is_terminal());
    assert!(!TaskState::Running.is_settled());
}

// ---------- store ----------

#[test]
fn project_roundtrip_and_upsert() {
    let s = Store::open_in_memory().unwrap();
    let mut p = project();
    s.upsert_project(&p).unwrap();
    assert_eq!(s.get_project(p.id).unwrap(), Some(p.clone()));
    p.name = "renamed".into();
    s.upsert_project(&p).unwrap();
    assert_eq!(s.list_projects().unwrap(), vec![p.clone()]);
    assert_eq!(s.get_project(ProjectId::new()).unwrap(), None);
}

#[test]
fn task_roundtrip_with_all_fields() {
    let s = Store::open_in_memory().unwrap();
    let p = project();
    s.upsert_project(&p).unwrap();
    let dep = task(&p);
    s.insert_task(&dep).unwrap();
    let mut t = task(&p);
    t.mode = AgentMode::Interactive;
    t.state = TaskState::Review;
    t.branch = Some("halyard/abc".into());
    t.worktree = Some("/tmp/demo/.halyard/worktrees/abc".into());
    t.session_id = Some("sess".into());
    t.depends_on = vec![dep.id];
    t.result = Some("done".into());
    t.error = Some("warn".into());
    t.cost_usd = Some(1.25);
    t.tokens = Some(777);
    t.number = s.insert_task(&t).unwrap();
    assert_eq!(t.number, 2, "after its dependency");
    assert_eq!(s.get_task(t.id).unwrap(), Some(t.clone()));

    t.state = TaskState::Done;
    s.update_task(&t).unwrap();
    assert_eq!(s.get_task(t.id).unwrap().unwrap().state, TaskState::Done);
    assert_eq!(s.list_tasks(p.id).unwrap().len(), 2);
}

#[test]
fn update_missing_task_is_not_found() {
    let s = Store::open_in_memory().unwrap();
    let p = project();
    s.upsert_project(&p).unwrap();
    let t = task(&p);
    assert!(matches!(s.update_task(&t), Err(StoreError::NotFound(_))));
}

#[test]
fn events_append_list_and_seq() {
    let s = Store::open_in_memory().unwrap();
    let p = project();
    s.upsert_project(&p).unwrap();
    let t = task(&p);
    s.insert_task(&t).unwrap();
    assert_eq!(s.last_seq(t.id).unwrap(), None);
    let kinds = [
        AgentEventKind::Text {
            text: "a".into(),
            delta: false,
        },
        AgentEventKind::ToolStart {
            id: "1".into(),
            name: "Write".into(),
            input: serde_json::json!({"p": 1}),
        },
        AgentEventKind::Result {
            success: true,
            text: Some("x".into()),
            cost_usd: Some(0.1),
            input_tokens: Some(3),
            output_tokens: None,
        },
    ];
    for (i, k) in kinds.iter().enumerate() {
        s.append_event(&AgentEvent {
            task_id: t.id,
            seq: i as u64,
            at: Utc::now(),
            kind: k.clone(),
        })
        .unwrap();
    }
    assert_eq!(s.last_seq(t.id).unwrap(), Some(2));
    let all = s.list_events(t.id, None).unwrap();
    assert_eq!(
        all.iter().map(|e| e.kind.clone()).collect::<Vec<_>>(),
        kinds.to_vec()
    );
    let after = s.list_events(t.id, Some(0)).unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].seq, 1);
    // duplicate seq rejected
    assert!(s.append_event(&all[0]).is_err());
}

#[test]
fn delete_project_cascades() {
    let s = Store::open_in_memory().unwrap();
    let p = project();
    s.upsert_project(&p).unwrap();
    let t = task(&p);
    s.insert_task(&t).unwrap();
    s.append_event(&AgentEvent {
        task_id: t.id,
        seq: 0,
        at: Utc::now(),
        kind: AgentEventKind::Error {
            message: "e".into(),
        },
    })
    .unwrap();
    s.delete_project(p.id).unwrap();
    assert_eq!(s.get_task(t.id).unwrap(), None);
    assert!(s.list_events(t.id, None).unwrap().is_empty());
}

#[test]
fn file_store_persists_across_reopen() {
    let dir = std::env::temp_dir().join(format!("orch-store-{}", TaskId::new().short()));
    let path = dir.join("nested/db.sqlite");
    let p = project();
    {
        let s = Store::open(&path).unwrap();
        s.upsert_project(&p).unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.list_projects().unwrap(), vec![p]);
    drop(s);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn store_is_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Store>();
}

#[test]
fn short_ids_differ_for_ids_created_together() {
    let ids: Vec<_> = (0..200).map(|_| TaskId::new().short()).collect();
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len());
    assert!(ids.iter().all(|s| s.len() == 8));
}

#[test]
fn settings_round_trip() {
    let s = Store::open_in_memory().unwrap();
    assert_eq!(s.setting("k").unwrap(), None);
    s.set_setting("k", Some("a")).unwrap();
    s.set_setting("k", Some("b")).unwrap();
    assert_eq!(s.setting("k").unwrap().as_deref(), Some("b"));
    s.set_setting("k", None).unwrap();
    assert_eq!(s.setting("k").unwrap(), None);
}

#[test]
fn tasks_are_numbered_per_project() {
    let s = Store::open_in_memory().unwrap();
    let (a, b) = (project(), project());
    s.upsert_project(&a).unwrap();
    s.upsert_project(&b).unwrap();
    assert_eq!(s.insert_task(&task(&a)).unwrap(), 1);
    assert_eq!(s.insert_task(&task(&a)).unwrap(), 2);
    assert_eq!(s.insert_task(&task(&b)).unwrap(), 1);
    let t = task(&a);
    assert_eq!(s.insert_task(&t).unwrap(), 3);
    assert_eq!(s.get_task(t.id).unwrap().unwrap().number, 3);
}

#[test]
fn a_dependency_in_another_repository_must_be_merged() {
    let (here, there) = (project(), project());
    let t = task(&here);
    let met = |p: &Project, state| dependency_met(&t, &Task { state, ..task(p) });
    use TaskState::*;
    assert!(met(&here, Review) && met(&here, Done));
    assert!(!met(&there, Review) && met(&there, Done));
    for s in [Backlog, Running, Failed, Cancelled] {
        assert!(!met(&here, s) && !met(&there, s));
    }
}

#[test]
fn workspaces_keep_their_projects_in_order() {
    let s = Store::open_in_memory().unwrap();
    let (a, b) = (project(), project());
    s.upsert_project(&a).unwrap();
    s.upsert_project(&b).unwrap();
    let mut w = Workspace {
        id: WorkspaceId::new(),
        name: "shop".into(),
        projects: vec![b.id, a.id],
        orchestrator_agent: "claude".into(),
        created_at: a.created_at,
    };
    s.upsert_workspace(&w).unwrap();
    assert_eq!(s.list_workspaces().unwrap(), [w.clone()]);
    let t = Task {
        workspace_id: Some(w.id),
        note: None,
        ..task(&a)
    };
    s.insert_task(&t).unwrap();
    assert_eq!(s.get_task(t.id).unwrap().unwrap().workspace_id, Some(w.id));
    // A deleted project leaves; the workspace and a task that names it are independent.
    s.delete_project(b.id).unwrap();
    w.projects = vec![a.id];
    assert_eq!(s.list_workspaces().unwrap(), [w.clone()]);
    s.delete_workspace(w.id).unwrap();
    assert!(s.list_workspaces().unwrap().is_empty());
    s.update_task(&t).unwrap();
}
