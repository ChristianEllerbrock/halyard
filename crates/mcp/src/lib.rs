//! MCP server exposed to the orchestrator AI.
//!
//! One server per orchestrator (of a project or a workspace), on `127.0.0.1:<random port>/mcp`, protected by a random
//! bearer token (any local process could otherwise start agents with auto-approve).

mod activity;
pub mod bridge;
pub mod catalog;
pub mod launcher;
pub mod prompt;
mod status;
mod tools;

pub use tools::futures_shim::BoxFuture;
pub use tools::{AutoApprove, MAX_CALL_SECS, MergeApprover, NeverApprove, OrchestratorTools};

use anyhow::Result;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use orch_core::model::Scope;
use orch_runtime::Runtime;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// A running MCP server. Dropping it does not stop it; call [`McpServer::shutdown`].
pub struct McpServer {
    pub addr: SocketAddr,
    pub token: String,
    cancel: CancellationToken,
    calls: Arc<activity::CallActivity>,
    prompt: Arc<prompt::Prompt>,
}

/// Where the hooks of the orchestrator's CLI report (see [`prompt`]).
const SIGNAL_PATH: &str = "/signal/";
/// A longer report, of a tool that returned very much, is not read.
const MAX_REPORT: usize = 16 * 1024 * 1024;

impl McpServer {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.addr.port())
    }

    /// JSON for `claude --mcp-config <file>`.
    pub fn claude_config_json(&self, server_name: &str) -> serde_json::Value {
        serde_json::json!({
            "mcpServers": {
                server_name: {
                    "type": "http",
                    "url": self.url(),
                    "headers": { "Authorization": format!("Bearer {}", self.token) }
                }
            }
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(port: u16, token: String) -> Self {
        Self {
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            token,
            cancel: CancellationToken::new(),
            calls: Arc::default(),
            prompt: Arc::default(),
        }
    }

    /// The address for the hook that reports `word` for the CLI session `session`.
    pub(crate) fn signal_url(&self, session: u32, word: &str) -> String {
        let port = self.addr.port();
        format!("http://127.0.0.1:{port}{SIGNAL_PATH}{session}/{word}")
    }

    /// The prompt of the orchestrator's CLI.
    pub fn prompt(&self) -> &Arc<prompt::Prompt> {
        &self.prompt
    }

    /// Time since the orchestrator's last tool call ended: zero while it is inside one, `None`
    /// before its first.
    pub fn idle_for(&self) -> Option<std::time::Duration> {
        self.calls.idle_for()
    }

    pub fn shutdown(&self) {
        self.cancel.cancel();
    }
}

/// Start serving the tools for a project or workspace on an ephemeral localhost port.
pub async fn serve(
    runtime: Arc<Runtime>,
    scope: impl Into<Scope>,
    approver: Arc<dyn MergeApprover>,
) -> Result<McpServer> {
    serve_with_call_limit(
        runtime,
        scope,
        approver,
        std::time::Duration::from_secs(tools::MAX_CALL_SECS),
    )
    .await
}

/// Like [`serve`], with a different longest wait for one tool call (tests use a short one).
pub async fn serve_with_call_limit(
    runtime: Arc<Runtime>,
    scope: impl Into<Scope>,
    approver: Arc<dyn MergeApprover>,
    call_limit: std::time::Duration,
) -> Result<McpServer> {
    serve_with_limits(
        runtime,
        scope,
        approver,
        call_limit,
        status::UPDATE_INTERVAL,
    )
    .await
}

/// Like [`serve_with_call_limit`], also with a different time between two status updates.
pub async fn serve_with_limits(
    runtime: Arc<Runtime>,
    scope: impl Into<Scope>,
    approver: Arc<dyn MergeApprover>,
    call_limit: std::time::Duration,
    update_interval: std::time::Duration,
) -> Result<McpServer> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = listener.local_addr()?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    let cancel = CancellationToken::new();

    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(cancel.child_token())
        .with_allowed_hosts([
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            format!("127.0.0.1:{}", addr.port()),
            format!("localhost:{}", addr.port()),
        ]);
    let scope = scope.into();
    let merges = tools::PendingMerges::default();
    let clock = status::shared_clock(update_interval);
    let calls = Arc::new(activity::CallActivity::default());
    let session_calls = calls.clone();
    status::watch(runtime.clone(), scope, clock.clone(), cancel.child_token());
    let service = StreamableHttpService::new(
        move || {
            Ok(
                OrchestratorTools::new(runtime.clone(), scope, approver.clone())
                    .with_merges(merges.clone())
                    .with_clock(clock.clone())
                    .with_calls(session_calls.clone())
                    .with_call_limit(call_limit),
            )
        },
        Arc::new(LocalSessionManager::default()),
        config,
    );

    let prompt = Arc::new(prompt::Prompt::default());
    let heard = prompt.clone();
    let expected = format!("Bearer {token}");
    let stop = cancel.clone();
    tokio::spawn(async move {
        loop {
            let stream = tokio::select! {
                _ = stop.cancelled() => break,
                accepted = listener.accept() => match accepted {
                    Ok((s, _)) => s,
                    Err(e) => {
                        tracing::warn!("mcp accept failed: {e}");
                        continue;
                    }
                },
            };
            let service = service.clone();
            let heard = heard.clone();
            let expected = expected.clone();
            let stop = stop.clone();
            tokio::spawn(async move {
                let svc =
                    hyper::service::service_fn(move |req: http::Request<hyper::body::Incoming>| {
                        let mut service = service.clone();
                        let heard = heard.clone();
                        let authorized = req
                            .headers()
                            .get(http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            == Some(expected.as_str());
                        async move {
                            if !authorized {
                                return Ok::<_, Infallible>(unauthorized());
                            }
                            if req.uri().path().starts_with(SIGNAL_PATH) {
                                return Ok(hear(req, &heard).await);
                            }
                            tower_service::Service::call(&mut service, req).await
                        }
                    });
                let conn = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc);
                tokio::select! {
                    r = conn => if let Err(e) = r {
                        tracing::debug!("mcp connection ended: {e}");
                    },
                    _ = stop.cancelled() => {}
                }
            });
        }
    });

    Ok(McpServer {
        addr,
        token,
        cancel,
        calls,
        prompt,
    })
}

/// Take in what a hook reports. The answer is empty in any case: whatever a hook answers can
/// change what the CLI does.
async fn hear(
    req: http::Request<hyper::body::Incoming>,
    prompt: &prompt::Prompt,
) -> http::Response<BoxBody<Bytes, Infallible>> {
    let address = req.uri().path()[SIGNAL_PATH.len()..].to_string();
    let body = Limited::new(req.into_body(), MAX_REPORT).collect().await;
    let report = body
        .ok()
        .and_then(|b| serde_json::from_slice(&b.to_bytes()).ok());
    if let (Some((session, word)), Some(report)) = (address.split_once('/'), report)
        && let (Ok(session), Some(signal)) = (session.parse(), prompt::Signal::parse(word, &report))
    {
        prompt.signal(session, signal);
    }
    http::Response::new(Full::new(Bytes::new()).boxed())
}

fn unauthorized() -> http::Response<BoxBody<Bytes, Infallible>> {
    let body = Full::new(Bytes::from_static(b"unauthorized")).boxed();
    let mut res = http::Response::new(body);
    *res.status_mut() = http::StatusCode::UNAUTHORIZED;
    res
}
