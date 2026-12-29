//! Talks to the real HTTP MCP server with the rmcp client.

use orch_core::bus::{BusEvent, EventBus};
use orch_core::model::*;
use orch_core::store::Store;
use orch_mcp::{AutoApprove, McpServer, serve};
use orch_runtime::Runtime;
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

static N: AtomicU32 = AtomicU32::new(0);

pub fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "orch-mcp-{}-{}-{tag}",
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

/// Fake claude-format agent that writes `$PROMPT` into out.txt.
fn fake_agent() -> AgentSpec {
    let path = tmpdir("bin").join("fake");
    fs::write(
        &path,
        r#"#!/bin/sh
PROMPT=""
while [ $# -gt 0 ]; do case "$1" in -p) PROMPT="$2"; shift 2;; *) shift;; esac; done
echo '{"type":"system","subtype":"init","session_id":"s1","model":"fake"}'
echo "$PROMPT" > out.txt
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"did it"}]}}'
echo '{"type":"result","subtype":"success","is_error":false,"result":"all done","total_cost_usd":0.25}'
"#,
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    AgentSpec {
        name: "fake".into(),
        kind: AgentKind::Claude,
        command: path.to_string_lossy().into(),
        mode: AgentMode::Headless,
        extra_args: vec![],
        auto_approve: true,
        description: "test agent".into(),
    }
}

/// A repository in a folder of that name, as a repository of a project with several is
/// called by its folder.
fn repo(name: &str) -> PathBuf {
    let root = tmpdir("repo").join(name);
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "T"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("README"), "x\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "init"]);
    root
}

pub async fn start() -> (Arc<Runtime>, Project, McpServer) {
    let root = repo("demo");
    let rt = Runtime::new(
        Arc::new(Store::open_in_memory().unwrap()),
        EventBus::default(),
        vec![fake_agent()],
    );
    let p = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "demo".into(),
            root,
            orchestrator_agent: "fake".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    let server = serve(rt.clone(), p.id, Arc::new(AutoApprove))
        .await
        .unwrap();
    (rt, p, server)
}

pub fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn args(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    v.as_object().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_over_http_end_to_end() {
    let (_rt, p, server) = start().await;
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(server.url())
            .auth_header(server.token.clone()),
    );
    let client = ().serve(transport).await.expect("initialize");

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    for n in ["list_agents", "create_task", "wait_for_tasks"] {
        assert!(names.contains(&n.to_string()), "{names:?}");
    }

    let agents = client
        .call_tool(CallToolRequestParams::new("list_agents"))
        .await
        .unwrap();
    assert!(text(&agents).contains("\"fake\""));

    let created = client
        .call_tool(
            CallToolRequestParams::new("create_task").with_arguments(args(serde_json::json!({
                "title": "write", "description": "hello mcp", "agent": "fake"
            }))),
        )
        .await
        .unwrap();
    assert_ne!(created.is_error, Some(true), "{}", text(&created));
    let task: serde_json::Value = serde_json::from_str(&text(&created)).unwrap();
    let id = task["id"].as_str().unwrap().to_string();

    let waited = client
        .call_tool(
            CallToolRequestParams::new("wait_for_tasks").with_arguments(args(serde_json::json!({
                "ids": [id], "timeout_seconds": 20
            }))),
        )
        .await
        .unwrap();
    let w: serde_json::Value = serde_json::from_str(&text(&waited)).unwrap();
    assert_eq!(w["all_settled"], true, "{w}");
    assert_eq!(w["tasks"][0]["state"], "review");
    assert_eq!(w["tasks"][0]["result"], "all done");

    // errors come back as tool errors, not protocol failures
    let bad = client
        .call_tool(
            CallToolRequestParams::new("create_task").with_arguments(args(serde_json::json!({
                "title": "x", "description": "y", "agent": "nobody"
            }))),
        )
        .await
        .unwrap();
    assert_eq!(bad.is_error, Some(true));
    assert!(text(&bad).contains("unknown agent"));

    let _ = p;
    client.cancel().await.ok();
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_missing_or_wrong_token() {
    let (_rt, _p, server) = start().await;
    for header in [None, Some("wrong".to_string())] {
        let mut cfg = StreamableHttpClientTransportConfig::with_uri(server.url());
        if let Some(h) = header {
            cfg = cfg.auth_header(h);
        }
        let res = ().serve(StreamableHttpClientTransport::from_config(cfg)).await;
        assert!(res.is_err(), "unauthenticated client must not initialize");
    }
    server.shutdown();
}

#[test]
fn claude_config_shape() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (_r, _p, server) = rt.block_on(start());
    let cfg = server.claude_config_json("halyard");
    let s = &cfg["mcpServers"]["halyard"];
    assert_eq!(s["type"], "http");
    assert_eq!(s["url"], server.url());
    assert_eq!(
        s["headers"]["Authorization"],
        format!("Bearer {}", server.token)
    );
}

async fn call(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
    name: &'static str,
    a: serde_json::Value,
) -> CallToolResult {
    let mut params = CallToolRequestParams::new(name);
    if let Some(obj) = a.as_object() {
        params = params.with_arguments(obj.clone());
    }
    client.call_tool(params).await.unwrap()
}

async fn connect(server: &McpServer) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(server.url())
            .auth_header(server.token.clone()),
    );
    ().serve(transport).await.expect("initialize")
}

#[tokio::test(flavor = "multi_thread")]
async fn full_task_flow_through_tools() {
    let (_rt, p, server) = start().await;
    let c = connect(&server).await;

    let created = call(
        &c,
        "create_task",
        serde_json::json!({"title": "t", "description": "line one", "agent": "fake"}),
    )
    .await;
    let id = serde_json::from_str::<serde_json::Value>(&text(&created)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let w = call(
        &c,
        "wait_for_tasks",
        serde_json::json!({"ids": [id], "timeout_seconds": 20}),
    )
    .await;
    assert!(text(&w).contains("\"review\""), "{}", text(&w));

    let list = call(&c, "list_tasks", serde_json::json!({})).await;
    assert!(text(&list).contains(&id));
    let get = call(&c, "get_task", serde_json::json!({"id": id})).await;
    assert!(text(&get).contains("all done"));

    let out = text(&call(&c, "read_task_output", serde_json::json!({"id": id})).await);
    assert!(out.contains("> line one"), "{out}");
    assert!(out.contains("did it"));
    assert!(out.contains("[finished: success]"));
    let next: u64 = out
        .lines()
        .last()
        .unwrap()
        .trim_start_matches("next_seq: ")
        .parse()
        .unwrap();
    let rest = text(
        &call(
            &c,
            "read_task_output",
            serde_json::json!({"id": id, "after_seq": next - 1}),
        )
        .await,
    );
    assert!(
        !rest.contains("did it"),
        "after_seq filters old events: {rest}"
    );
    let short = text(
        &call(
            &c,
            "read_task_output",
            serde_json::json!({"id": id, "max_chars": 10}),
        )
        .await,
    );
    assert!(short.starts_with("…(earlier output truncated)"));

    let diff = text(&call(&c, "get_diff", serde_json::json!({"id": id})).await);
    assert!(diff.contains("+line one"), "{diff}");

    let follow = call(
        &c,
        "send_message",
        serde_json::json!({"id": id, "text": "line two"}),
    )
    .await;
    assert_ne!(follow.is_error, Some(true), "{}", text(&follow));
    call(
        &c,
        "wait_for_tasks",
        serde_json::json!({"ids": [id], "timeout_seconds": 20}),
    )
    .await;
    // wait until the follow-up run actually finished (wait may return on the old Review state)
    for _ in 0..100 {
        let o = text(&call(&c, "read_task_output", serde_json::json!({"id": id})).await);
        if o.matches("[finished: success]").count() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let merged = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    assert_ne!(merged.is_error, Some(true), "{}", text(&merged));
    assert!(text(&merged).starts_with("merged as "));
    assert_eq!(
        fs::read_to_string(p.root.join("out.txt")).unwrap(),
        "line two\n"
    );

    let again = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    assert_eq!(again.is_error, Some(true));

    // cancel a not-started task; unknown/foreign ids are tool errors
    let t2 = call(
        &c,
        "create_task",
        serde_json::json!({"title": "later", "description": "x", "agent": "fake", "start": false}),
    )
    .await;
    let id2 = serde_json::from_str::<serde_json::Value>(&text(&t2)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let cancelled = text(&call(&c, "cancel_task", serde_json::json!({"id": id2})).await);
    assert!(cancelled.contains("\"cancelled\""));
    let bad = call(&c, "get_task", serde_json::json!({"id": "not-an-id"})).await;
    assert_eq!(bad.is_error, Some(true));
    let foreign = call(
        &c,
        "get_task",
        serde_json::json!({"id": orch_core::model::TaskId::new().to_string()}),
    )
    .await;
    assert_eq!(foreign.is_error, Some(true));
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn declined_merge_keeps_task_in_review() {
    let (rt, p, server) = start().await;
    server.shutdown();
    let server = serve(rt.clone(), p.id, Arc::new(orch_mcp::NeverApprove))
        .await
        .unwrap();
    let c = connect(&server).await;
    let created = call(
        &c,
        "create_task",
        serde_json::json!({"title": "t", "description": "x", "agent": "fake"}),
    )
    .await;
    let id = serde_json::from_str::<serde_json::Value>(&text(&created)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &c,
        "wait_for_tasks",
        serde_json::json!({"ids": [id], "timeout_seconds": 20}),
    )
    .await;
    let m = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    assert_eq!(m.is_error, Some(true));
    assert!(text(&m).contains("declined"));
    assert!(
        text(&call(&c, "get_task", serde_json::json!({"id": id})).await).contains("\"review\"")
    );
    server.shutdown();
}

/// Resolves each approval when the test says so, like a user clicking later.
struct GatedApprove(std::sync::Mutex<Vec<tokio::sync::oneshot::Sender<bool>>>);
impl orch_mcp::MergeApprover for GatedApprove {
    fn approve(&self, _task: &Task) -> orch_mcp::BoxFuture<bool> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.0.lock().unwrap().push(tx);
        Box::pin(async move { rx.await.unwrap_or(false) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_approval_returns_waiting_then_outcome_without_asking_twice() {
    let (rt, p, server) = start().await;
    server.shutdown();
    let approver = Arc::new(GatedApprove(Default::default()));
    let server = orch_mcp::serve_with_call_limit(
        rt.clone(),
        p.id,
        approver.clone(),
        std::time::Duration::from_secs(1),
    )
    .await
    .unwrap();
    let c = connect(&server).await;
    let created = call(
        &c,
        "create_task",
        serde_json::json!({"title": "t", "description": "x", "agent": "fake"}),
    )
    .await;
    let id = serde_json::from_str::<serde_json::Value>(&text(&created)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    // The wait is capped at the call limit, then reports all_settled.
    let mut settled = false;
    for _ in 0..20 {
        let w = call(
            &c,
            "wait_for_tasks",
            serde_json::json!({"ids": [id], "timeout_seconds": 600}),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&text(&w)).unwrap();
        if v["all_settled"] == serde_json::json!(true) {
            settled = true;
            break;
        }
    }
    assert!(settled);

    // Nobody has answered yet: the call returns instead of blocking.
    let first = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    assert_ne!(first.is_error, Some(true), "{}", text(&first));
    assert!(text(&first).contains("Waiting for the user"));
    let again = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    assert!(text(&again).contains("Waiting for the user"));
    assert_eq!(approver.0.lock().unwrap().len(), 1, "asked the user twice");

    // The user approves later; the next call reports the merge.
    approver
        .0
        .lock()
        .unwrap()
        .pop()
        .unwrap()
        .send(true)
        .unwrap();
    // On a busy machine the merge itself can take longer than one call may.
    let mut done = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    for _ in 0..20 {
        if !text(&done).contains("Waiting for the user") {
            break;
        }
        done = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    }
    assert_ne!(done.is_error, Some(true), "{}", text(&done));
    assert!(text(&done).starts_with("merged as "), "{}", text(&done));
    let t: serde_json::Value = serde_json::from_str(&text(
        &call(&c, "get_task", serde_json::json!({"id": id})).await,
    ))
    .unwrap();
    assert_eq!(t["state"], "done");
    assert!(
        approver.0.lock().unwrap().is_empty(),
        "asked the user twice"
    );
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_tasks_reports_a_merge_the_user_approves_later() {
    let (rt, p, server) = start().await;
    server.shutdown();
    let approver = Arc::new(GatedApprove(Default::default()));
    let server = orch_mcp::serve_with_call_limit(
        rt.clone(),
        p.id,
        approver.clone(),
        std::time::Duration::from_secs(2),
    )
    .await
    .unwrap();
    let c = connect(&server).await;
    let created = call(
        &c,
        "create_task",
        serde_json::json!({"title": "t", "description": "x", "agent": "fake"}),
    )
    .await;
    let id = serde_json::from_str::<serde_json::Value>(&text(&created)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let wait = |c| {
        let id = id.clone();
        async move {
            let w = call(c, "wait_for_tasks", serde_json::json!({"ids": [id]})).await;
            serde_json::from_str::<serde_json::Value>(&text(&w)).unwrap()
        }
    };
    let mut settled = false;
    for _ in 0..20 {
        if wait(&c).await["all_settled"] == serde_json::json!(true) {
            settled = true;
            break;
        }
    }
    assert!(settled);

    let first = call(&c, "merge_task", serde_json::json!({"id": id})).await;
    assert!(text(&first).contains("Waiting for the user"));
    // A task whose merge awaits the user is not settled.
    let v = wait(&c).await;
    assert_eq!(v["all_settled"], false, "{v}");
    assert_eq!(v["merges_awaiting_approval"][0], id.as_str());

    // The user approves while the orchestrator waits: the wait returns with the outcome.
    let tx = approver.0.lock().unwrap().pop().unwrap();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        tx.send(true).unwrap();
    });
    let v = wait(&c).await;
    assert_eq!(v["merges"][0]["id"], id.as_str(), "{v}");
    assert_eq!(v["merges"][0]["merged"], true, "{v}");
    assert!(
        v["merges"][0]["outcome"]
            .as_str()
            .unwrap()
            .starts_with("merged as ")
    );
    assert_eq!(v["all_settled"], true, "{v}");
    assert_eq!(v["tasks"][0]["state"], "done", "{v}");
    // Reported once.
    let v = wait(&c).await;
    assert_eq!(v["merges"], serde_json::json!([]), "{v}");
    server.shutdown();
}

/// An agent that works until the test puts a file `go` into its worktree.
fn waiting_agent() -> AgentSpec {
    let agent = fake_agent();
    let script = fs::read_to_string(&agent.command).unwrap().replacen(
        "echo \"$PROMPT\" > out.txt",
        "i=0; while [ ! -f go ] && [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done",
        1,
    );
    fs::write(&agent.command, script).unwrap();
    agent
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_for_tasks_says_when_a_status_update_is_due() {
    use std::time::{Duration, Instant};
    let rt = Runtime::new(
        Arc::new(Store::open_in_memory().unwrap()),
        EventBus::default(),
        vec![waiting_agent()],
    );
    let p = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "demo".into(),
            root: repo("demo"),
            orchestrator_agent: "fake".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    let interval = Duration::from_secs(3);
    let server = orch_mcp::serve_with_limits(
        rt.clone(),
        p.id,
        Arc::new(AutoApprove),
        Duration::from_secs(30),
        interval,
    )
    .await
    .unwrap();
    let c = connect(&server).await;
    let start = |title: &'static str| {
        let c = &c;
        async move {
            let created = call(
                c,
                "create_task",
                serde_json::json!({"title": title, "description": "x", "agent": "fake"}),
            )
            .await;
            let v: serde_json::Value = serde_json::from_str(&text(&created)).unwrap();
            v["id"].as_str().unwrap().to_string()
        }
    };
    async fn wait(
        c: &rmcp::service::RunningService<rmcp::RoleClient, ()>,
        id: &str,
        secs: u64,
    ) -> serde_json::Value {
        let a = serde_json::json!({"ids": [id], "timeout_seconds": secs});
        serde_json::from_str(&text(&call(c, "wait_for_tasks", a).await)).unwrap()
    }
    let finish = |id: &str| {
        let id: TaskId = id.parse().unwrap();
        let worktree = rt.task(id).unwrap().worktree.unwrap();
        fs::write(worktree.join("go"), "").unwrap();
        let rt = rt.clone();
        async move {
            for _ in 0..200 {
                if rt.task(id).unwrap().state == TaskState::Review {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("the task did not finish");
        }
    };

    // Due in the middle of a wait: it returns early and names the working task.
    let id = start("long").await;
    let began = Instant::now();
    let v = wait(&c, &id, 30).await;
    assert!(began.elapsed() < Duration::from_secs(20), "{v}");
    assert_eq!(v["status_update_due"], true, "{v}");
    assert_eq!(v["all_settled"], false, "{v}");
    assert_eq!(v["running"][0]["id"], id.as_str(), "{v}");
    assert_eq!(v["running"][0]["number"], 1, "{v}");
    assert_eq!(v["running"][0]["title"], "long", "{v}");
    assert!(v["running"][0]["running_seconds"].as_u64().is_some(), "{v}");
    assert!(v["running"][0]["idle_seconds"].as_u64().is_some(), "{v}");
    assert!(v["running"][0].get("repo").is_none(), "{v}");

    // Reported: the next call has nothing to add.
    let v = wait(&c, &id, 1).await;
    assert!(v.get("status_update_due").is_none(), "{v}");
    assert!(v.get("running").is_none(), "{v}");

    // A new session of the CLI goes on with the same count: already due when it calls.
    tokio::time::sleep(interval).await;
    let again = connect(&server).await;
    let v = wait(&again, &id, 1).await;
    assert_eq!(v["status_update_due"], true, "{v}");

    // A finished task brings none.
    finish(&id).await;
    tokio::time::sleep(interval).await;
    let v = wait(&c, &id, 1).await;
    assert_eq!(v["all_settled"], true, "{v}");
    assert!(v.get("status_update_due").is_none(), "{v}");

    // A break between two calls, in which no one asked, starts the count afresh.
    let second = start("second").await;
    wait(&c, &second, 1).await;
    finish(&second).await;
    tokio::time::sleep(interval).await;
    let third = start("third").await;
    let v = wait(&c, &third, 1).await;
    assert!(v.get("status_update_due").is_none(), "{v}");
    finish(&third).await;
    server.shutdown();
}

/// Line-based JSON-RPC client over the stdio bridge.
struct BridgeClient {
    write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    read: tokio::io::Lines<tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
}

impl BridgeClient {
    fn start(url: String, token: String) -> Self {
        use tokio::io::AsyncBufReadExt;
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (br, bw) = tokio::io::split(theirs);
        tokio::spawn(async move { orch_mcp::bridge::bridge(&url, &token, br, bw).await });
        let (r, w) = tokio::io::split(ours);
        Self {
            write: w,
            read: tokio::io::BufReader::new(r).lines(),
        }
    }

    async fn send(&mut self, v: serde_json::Value) {
        use tokio::io::AsyncWriteExt;
        self.write
            .write_all(format!("{v}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn recv(&mut self) -> serde_json::Value {
        let line = tokio::time::timeout(std::time::Duration::from_secs(20), self.read.next_line())
            .await
            .expect("bridge reply in time")
            .unwrap()
            .expect("bridge open");
        serde_json::from_str(&line).unwrap()
    }
}

fn init_msg() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn stdio_bridge_reaches_the_tools() {
    let (_rt, _p, server) = start().await;
    let mut c = BridgeClient::start(server.url(), server.token.clone());
    c.send(init_msg()).await;
    let init = c.recv().await;
    assert_eq!(init["id"], 1, "{init}");
    assert!(init["result"]["serverInfo"].is_object(), "{init}");
    c.send(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;
    c.send(serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .await;
    let tools = c.recv().await;
    assert_eq!(tools["id"], 2, "{tools}");
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"create_task") && names.contains(&"merge_task"),
        "{names:?}"
    );
    c.send(serde_json::json!({
        "jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "list_agents", "arguments": {}}
    }))
    .await;
    let agents = c.recv().await;
    assert_eq!(agents["id"], 3, "{agents}");
    assert!(
        agents["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("fake")
    );
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn stdio_bridge_answers_errors_as_json_rpc() {
    let (_rt, _p, server) = start().await;
    let mut c = BridgeClient::start(server.url(), "wrong".into());
    c.send(init_msg()).await;
    let r = c.recv().await;
    assert_eq!(r["id"], 1, "{r}");
    assert!(
        r["error"]["message"].as_str().unwrap().contains("401"),
        "{r}"
    );
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workspace_orchestrator_works_on_all_its_repositories() {
    let (rt, api, own) = start().await;
    own.shutdown();
    let web = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "web".into(),
            root: repo("web"),
            orchestrator_agent: "fake".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    let other = rt
        .add_project(Project {
            id: ProjectId::new(),
            name: "other".into(),
            root: repo("other"),
            orchestrator_agent: "fake".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    let w = rt
        .save_workspace(Workspace {
            id: WorkspaceId::new(),
            name: "shop".into(),
            projects: vec![api.id, web.id],
            orchestrator_agent: "fake".into(),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    let server = serve(rt.clone(), w.id, Arc::new(AutoApprove))
        .await
        .unwrap();
    let c = connect(&server).await;
    let json = |r: &CallToolResult| -> serde_json::Value {
        serde_json::from_str(&text(r)).unwrap_or_else(|_| panic!("{}", text(r)))
    };
    let task = |repo: Option<&str>, deps: Vec<String>| {
        serde_json::json!({
            "title": "t", "description": "d", "agent": "fake", "repo": repo, "depends_on": deps,
        })
    };

    // The workspace's settings, whatever its repositories say.
    rt.set_preferred_worker(w.id, Some("fake")).unwrap();
    let agents = json(&call(&c, "list_agents", serde_json::json!({})).await);
    assert_eq!(
        (&agents[0]["allowed"], &agents[0]["preferred"]),
        (&true.into(), &true.into())
    );
    assert!(agents[0].get("allowed_in").is_none());

    // Credential sets: names and who can use them, never a value.
    let field = |value: &str| orch_runtime::credentials::FieldInput {
        name: "PASS".into(),
        hidden: true,
        value: Some(value.to_string().into()),
    };
    for (scope, set) in [
        (Scope::from(w.id), "staging"),
        (w.id.into(), "common"),
        (web.id.into(), "own"),
        (other.id.into(), "elsewhere"),
    ] {
        rt.save_credential_set(scope, None, set, vec![field("very-secret")])
            .unwrap();
    }
    let r = call(&c, "list_credentials", serde_json::json!({})).await;
    assert!(!text(&r).contains("very-secret"));
    let mut sets: Vec<String> = json(&r)
        .as_array()
        .unwrap()
        .iter()
        .map(|s| format!("{} {}", s["name"], s["repos"]))
        .collect();
    sets.sort();
    assert_eq!(
        sets,
        [r#""common" ["demo","web"]"#, r#""staging" ["demo","web"]"#]
    );

    // The repository must be named, and be one of the workspace's.
    let r = call(&c, "create_task", task(None, vec![])).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("demo ("), "{}", text(&r));
    let r = call(&c, "create_task", task(Some("other"), vec![])).await;
    assert_eq!(r.is_error, Some(true));

    let back = json(&call(&c, "create_task", task(Some("demo"), vec![])).await);
    assert_eq!(back["repo"], "demo");
    let back_id = back["id"].as_str().unwrap().to_string();
    let front = json(&call(&c, "create_task", task(Some("Web"), vec![back_id.clone()])).await);
    assert_eq!(
        (&front["repo"], &front["state"]),
        (&"web".into(), &"backlog".into())
    );
    let front_id = front["id"].as_str().unwrap().to_string();

    call(
        &c,
        "wait_for_tasks",
        serde_json::json!({"ids": [back_id], "timeout_seconds": 20}),
    )
    .await;
    let front = json(&call(&c, "get_task", serde_json::json!({"id": front_id})).await);
    assert_eq!(
        front["state"], "backlog",
        "in review is not enough across repositories"
    );
    let m = call(&c, "merge_task", serde_json::json!({"id": back_id})).await;
    assert!(text(&m).starts_with("merged as"), "{}", text(&m));
    let r = json(
        &call(
            &c,
            "wait_for_tasks",
            serde_json::json!({"ids": [front_id], "timeout_seconds": 20}),
        )
        .await,
    );
    assert_eq!(r["tasks"][0]["state"], "review", "{r}");

    // Tasks of a project outside the workspace stay out of reach.
    let foreign = rt
        .create_task(
            other.id,
            orch_runtime::NewTask {
                title: "x".into(),
                description: "x".into(),
                agent: "fake".into(),
                mode: None,
                depends_on: vec![],
                model: None,
                difficulty: None,
                workspace: None,
                note: None,
                held: false,
            },
        )
        .unwrap();
    let r = call(
        &c,
        "get_task",
        serde_json::json!({"id": foreign.id.to_string()}),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
    let list = json(&call(&c, "list_tasks", serde_json::json!({})).await);
    assert_eq!(list.as_array().unwrap().len(), 2);

    // A note taken by the workspace's orchestrator becomes a task of the workspace.
    let note = rt
        .add_note(
            web.id,
            Note {
                kind: NoteKind::Bug,
                title: "Login fails".into(),
                text: String::new(),
            },
        )
        .unwrap();
    let mut args = task(None, vec![]);
    args["note"] = note.id.to_string().into();
    args["start"] = false.into();
    let taken = json(&call(&c, "create_task", args).await);
    assert_eq!(taken["id"], note.id.to_string());
    let stored = rt.task(note.id).unwrap();
    assert_eq!(stored.workspace_id, Some(w.id));
    assert_eq!(rt.settings_scope(&stored), Scope::from(w.id));

    call(
        &c,
        "save_handoff",
        serde_json::json!({"note": "both merged"}),
    )
    .await;
    assert_eq!(rt.handoff(w.id).unwrap().note, "both merged");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_orchestrator_turns_a_note_into_a_task() {
    let (rt, p, server) = start().await;
    let c = connect(&server).await;
    let note = rt
        .add_note(
            p.id,
            orch_core::model::Note {
                kind: orch_core::model::NoteKind::Bug,
                title: "Login fails".into(),
                text: "after a reset".into(),
            },
        )
        .unwrap();
    let id = note.id.to_string();
    let json = |r: &CallToolResult| serde_json::from_str::<serde_json::Value>(&text(r)).unwrap();

    let list = json(&call(&c, "list_tasks", serde_json::json!({})).await);
    assert_eq!(list[0]["state"], "note");
    assert_eq!(list[0]["note"]["kind"], "bug");
    assert_eq!(list[0]["note"]["text"], "after a reset");
    // Waiting for it would never end.
    let w = call(&c, "wait_for_tasks", serde_json::json!({"ids": [id]})).await;
    assert_eq!(w.is_error, Some(true));
    let other = json(
        &call(
            &c,
            "create_task",
            serde_json::json!({"title": "o", "description": "o", "agent": "fake"}),
        )
        .await,
    );
    let w = call(
        &c,
        "wait_for_tasks",
        serde_json::json!({"ids": [other["id"]], "timeout_seconds": 20}),
    )
    .await;
    assert_eq!(json(&w)["open_notes"][0]["id"], id.as_str());

    let made = json(
        &call(
            &c,
            "create_task",
            serde_json::json!({"title": "Fix the login", "description": "brief", "agent": "fake",
                "note": id}),
        )
        .await,
    );
    assert_eq!(
        (&made["id"], &made["number"]),
        (&list[0]["id"], &list[0]["number"])
    );
    assert_eq!(made["title"], "Fix the login");
    let w = call(
        &c,
        "wait_for_tasks",
        serde_json::json!({"ids": [id], "timeout_seconds": 20}),
    )
    .await;
    assert_eq!(json(&w)["tasks"][0]["state"], "review", "{}", text(&w));
    assert_eq!(json(&w)["open_notes"].as_array().unwrap().len(), 0);
    let get = json(&call(&c, "get_task", serde_json::json!({"id": id})).await);
    assert_eq!(get["note"]["title"], "Login fails");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hard_task_needs_a_reason() {
    let (rt, _p, server) = start().await;
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(server.url())
            .auth_header(server.token.clone()),
    );
    let c = ().serve(transport).await.expect("initialize");
    let task = |difficulty: &str, reason: Option<&str>| {
        serde_json::json!({
            "title": "t", "description": "d", "agent": "fake", "start": false,
            "difficulty": difficulty, "hard_reason": reason,
        })
    };
    for (difficulty, reason) in [("hard", None), ("hard", Some(" ")), ("huge", None)] {
        let r = call(&c, "create_task", task(difficulty, reason)).await;
        assert_eq!(r.is_error, Some(true), "{difficulty}");
    }
    let brief = |r: &CallToolResult| {
        assert_ne!(r.is_error, Some(true), "{}", text(r));
        let v: serde_json::Value = serde_json::from_str(&text(r)).unwrap();
        let id = v["id"].as_str().unwrap().parse().unwrap();
        (rt.task(id).unwrap().description, v["difficulty"].clone())
    };
    let hard = call(&c, "create_task", task("hard", Some("cause unknown"))).await;
    let (description, difficulty) = brief(&hard);
    assert_eq!(
        description,
        "d\n\nWhy this task is rated hard: cause unknown"
    );
    assert_eq!(difficulty, "hard");
    let (description, difficulty) = brief(&call(&c, "create_task", task("medium", None)).await);
    assert_eq!(
        (description.as_str(), difficulty.as_str()),
        ("d", Some("medium"))
    );
    c.cancel().await.ok();
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn reading_a_task_in_review_is_published_and_auto_merge_reported() {
    let (rt, p, server) = start().await;
    let c = connect(&server).await;
    // Also held back, so there is a task that is not in review to read.
    let create = |start: bool| {
        call(
            &c,
            "create_task",
            serde_json::json!({"title": "t", "description": "x", "agent": "fake", "start": start}),
        )
    };
    let id_of = |r: &CallToolResult| {
        let v: serde_json::Value = serde_json::from_str(&text(r)).unwrap();
        v["id"].as_str().unwrap().to_string()
    };
    let id = id_of(&create(true).await);
    let backlog = id_of(&create(false).await);

    let mut events = rt.bus().subscribe();
    let mut looks = move || {
        let mut looked = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let BusEvent::TaskLookedAt(id) = event {
                looked.push(id.to_string());
            }
        }
        looked
    };
    let mut events = rt.bus().subscribe();
    let mut knows = move || {
        let events = std::iter::from_fn(|| events.try_recv().ok());
        let seen = events.filter(|e| matches!(e, BusEvent::TaskSeen(_)));
        seen.count()
    };
    let parsed = |r: CallToolResult| serde_json::from_str::<serde_json::Value>(&text(&r)).unwrap();

    let waited = loop {
        let v = parsed(
            call(
                &c,
                "wait_for_tasks",
                serde_json::json!({"ids": [id], "timeout_seconds": 20}),
            )
            .await,
        );
        if v["all_settled"] == true {
            break v;
        }
    };
    assert_eq!(knows(), 1, "waiting told it that the task is in review");
    call(&c, "list_tasks", serde_json::json!({})).await;
    assert_eq!(looks(), Vec::<String>::new(), "waiting and listing");

    // A new project merges unasked; turning it off shows.
    assert_eq!(waited["tasks"][0]["auto_merge"], true, "{waited}");
    rt.set_auto_merge(p.id, false).unwrap();
    for tool in ["get_task", "read_task_output", "get_diff"] {
        let answer = call(&c, tool, serde_json::json!({"id": id})).await;
        assert_ne!(answer.is_error, Some(true), "{}", text(&answer));
        assert_eq!(looks(), std::slice::from_ref(&id), "{tool}");
        assert_eq!(knows(), 1, "{tool}");
        if tool == "get_task" {
            assert_eq!(parsed(answer)["auto_merge"], false);
        }
    }

    // Only tasks that wait for a review.
    let v = parsed(call(&c, "get_task", serde_json::json!({"id": backlog})).await);
    assert!(v.get("auto_merge").is_none(), "{v}");
    assert_eq!(
        (&v["state"], &v["held"]),
        (&"backlog".into(), &true.into()),
        "the other task's end must not start a held one"
    );
    call(&c, "read_task_output", serde_json::json!({"id": backlog})).await;
    assert_eq!(looks(), Vec::<String>::new());
    assert!(server.idle_for().is_some(), "the calls count as activity");
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_created_without_start_runs_with_start_task() {
    let (_rt, _p, server) = start().await;
    let c = connect(&server).await;
    let parsed = |r: CallToolResult| serde_json::from_str::<serde_json::Value>(&text(&r)).unwrap();
    let made = parsed(
        call(
            &c,
            "create_task",
            serde_json::json!({"title": "t", "description": "x", "agent": "fake", "start": false}),
        )
        .await,
    );
    assert_eq!(
        (&made["state"], &made["held"]),
        (&"backlog".into(), &true.into())
    );
    let id = made["id"].clone();

    let started = parsed(call(&c, "start_task", serde_json::json!({"id": id})).await);
    assert_eq!(started["state"], "running", "{started}");
    assert!(started.get("held").is_none(), "{started}");
    let again = call(&c, "start_task", serde_json::json!({"id": id})).await;
    assert_eq!(again.is_error, Some(true));
    assert!(
        text(&again).contains("only a task in Backlog"),
        "{}",
        text(&again)
    );
    let w = parsed(
        call(
            &c,
            "wait_for_tasks",
            serde_json::json!({"ids": [id], "timeout_seconds": 20}),
        )
        .await,
    );
    assert_eq!(w["tasks"][0]["state"], "review", "{w}");
    server.shutdown();
}

/// Report as a hook of the orchestrator's CLI does; returns the answer's status and length.
async fn report(server: &McpServer, token: &str, path: &str, body: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_say_whether_the_cli_stands_at_its_prompt() {
    let (_rt, _p, server) = start().await;
    let session = server.prompt().new_session();
    let idle = format!("/signal/{session}/idle");

    let refused = report(&server, "wrong", &idle, "{}").await;
    assert!(refused.starts_with("HTTP/1.1 401"), "{refused}");
    assert!(server.prompt().ready().is_none());

    for (path, body) in [
        ("/signal/0/idle".to_string(), "{}"),
        (format!("/signal/{session}/other"), "{}"),
        ("/signal/idle".to_string(), "{}"),
        (idle.clone(), "no json"),
        (idle.clone(), r#"{"agent_id": "a1"}"#),
    ] {
        let answer = report(&server, &server.token, &path, body).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(server.prompt().ready().is_none(), "{path} {body}");
    }

    // What a hook answers can steer the CLI, so the answer is empty.
    let answer = report(&server, &server.token, &idle, "{}").await;
    assert!(answer.ends_with("\r\n\r\n"), "{answer}");
    assert!(server.prompt().ready().is_some());

    let submitted = format!("/signal/{session}/submitted");
    report(&server, &server.token, &submitted, r#"{"prompt": "go"}"#).await;
    assert!(server.prompt().ready().is_none());
    server.shutdown();
}
