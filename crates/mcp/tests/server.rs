//! Talks to the real HTTP MCP server with the rmcp client.

use orch_core::bus::EventBus;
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

pub async fn start() -> (Arc<Runtime>, Project, McpServer) {
    let root = tmpdir("repo");
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "T"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    fs::write(root.join("README"), "x\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "init"]);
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
    let cfg = server.claude_config_json("orchestrator");
    let s = &cfg["mcpServers"]["orchestrator"];
    assert_eq!(s["type"], "http");
    assert_eq!(s["url"], server.url());
    assert_eq!(
        s["headers"]["Authorization"],
        format!("Bearer {}", server.token)
    );
}
