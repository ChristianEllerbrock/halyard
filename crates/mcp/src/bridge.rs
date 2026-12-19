//! stdio ⇄ streamable-HTTP bridge, for CLIs that can only launch MCP servers as processes
//! (`orchestrator mcp-stdio`). Each JSON-RPC line read from the input is POSTed to the
//! project's MCP server; the replies (plain JSON or an SSE stream) are written back as lines.
//!
//! The server's address and token come from the environment ([`URL_ENV`], [`TOKEN_ENV`]),
//! which the app sets only for the orchestrator it launches. The CLI's MCP config therefore
//! holds no secret, and other sessions of the same CLI (including workers) get no tools.

use anyhow::{Context as _, Result, anyhow};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::TokioExecutor;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

pub const URL_ENV: &str = "ORCHESTRATOR_MCP_URL";
pub const TOKEN_ENV: &str = "ORCHESTRATOR_MCP_TOKEN";

type HttpClient = Client<HttpConnector, Full<Bytes>>;

#[derive(Default)]
struct Session {
    id: Option<String>,
    protocol: Option<String>,
}

#[derive(Clone)]
struct Bridge {
    client: HttpClient,
    uri: hyper::Uri,
    auth: String,
    session: Arc<Mutex<Session>>,
    out: mpsc::UnboundedSender<String>,
}

/// Run the bridge from the environment on stdin/stdout until stdin closes.
pub async fn run_stdio_from_env() -> Result<()> {
    let url = std::env::var(URL_ENV).map_err(|_| {
        anyhow!(
            "{URL_ENV} is not set: the orchestrator MCP server is only available to an \
             orchestrator started by the orchestrator app"
        )
    })?;
    let token = std::env::var(TOKEN_ENV).with_context(|| format!("{TOKEN_ENV} is not set"))?;
    bridge(&url, &token, tokio::io::stdin(), tokio::io::stdout()).await
}

/// Forward JSON-RPC lines from `input` to the server at `url` and write replies to `output`.
pub async fn bridge<R, W>(url: &str, token: &str, input: R, output: W) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(line) = out_rx.recv().await {
            output.write_all(line.as_bytes()).await?;
            output.write_all(b"\n").await?;
            output.flush().await?;
        }
        anyhow::Ok(())
    });
    let b = Bridge {
        client: Client::builder(TokioExecutor::new()).build_http(),
        uri: url.parse().with_context(|| format!("bad MCP url {url}"))?,
        auth: format!("Bearer {token}"),
        session: Arc::default(),
        out,
    };
    let mut lines = BufReader::new(input).lines();
    let mut inflight = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        // Requests run concurrently: a long tool call must not hold up pings or other calls.
        let b2 = b.clone();
        inflight.spawn(async move { b2.forward(line).await });
        while inflight.try_join_next().is_some() {}
    }
    inflight.abort_all();
    b.close_session().await;
    drop(b);
    writer.await.map_err(|e| anyhow!("writer: {e}"))?
}

impl Bridge {
    fn request(&self, method: hyper::Method) -> http::request::Builder {
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(self.uri.clone())
            .header("authorization", &self.auth)
            .header("accept", "application/json, text/event-stream");
        let s = self.session.lock().expect("session lock");
        if let Some(id) = &s.id {
            req = req.header("mcp-session-id", id);
        }
        if let Some(v) = &s.protocol {
            req = req.header("mcp-protocol-version", v);
        }
        req
    }

    async fn forward(&self, line: String) {
        let id = serde_json::from_str::<serde_json::Value>(&line)
            .ok()
            .and_then(|v| v.get("id").cloned());
        if let Err(e) = self.post(line).await {
            match id {
                // Answer the request so the client does not wait for its timeout.
                Some(id) => self.send_value(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32000, "message": format!("orchestrator MCP bridge: {e:#}") },
                })),
                None => eprintln!("orchestrator MCP bridge: {e:#}"),
            }
        }
    }

    async fn post(&self, line: String) -> Result<()> {
        let req = self
            .request(hyper::Method::POST)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(line)))?;
        let resp = self
            .client
            .request(req)
            .await
            .context("cannot reach the orchestrator app (is it still running?)")?;
        if let Some(id) = resp.headers().get("mcp-session-id")
            && let Ok(id) = id.to_str()
        {
            self.session.lock().expect("session lock").id = Some(id.to_string());
        }
        let status = resp.status();
        if status == hyper::StatusCode::ACCEPTED {
            return Ok(());
        }
        let is_sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let mut body = resp.into_body();
        if !status.is_success() {
            let bytes = body.collect().await?.to_bytes();
            return Err(anyhow!(
                "server answered {status}: {}",
                String::from_utf8_lossy(&bytes).trim()
            ));
        }
        if !is_sse {
            let bytes = body.collect().await?.to_bytes();
            if !bytes.is_empty() {
                self.send_json_text(&String::from_utf8_lossy(&bytes));
            }
            return Ok(());
        }
        let mut sse = SseParser::default();
        while let Some(frame) = body.frame().await {
            if let Ok(data) = frame?.into_data() {
                for msg in sse.push(&String::from_utf8_lossy(&data)) {
                    self.send_json_text(&msg);
                }
            }
        }
        for msg in sse.finish() {
            self.send_json_text(&msg);
        }
        Ok(())
    }

    /// Forward one JSON message as a single line (and learn the protocol version).
    fn send_json_text(&self, text: &str) {
        match serde_json::from_str::<serde_json::Value>(text) {
            Ok(v) => self.send_value(&v),
            Err(_) => eprintln!("orchestrator MCP bridge: dropped a non-JSON message"),
        }
    }

    fn send_value(&self, v: &serde_json::Value) {
        if let Some(p) = v
            .pointer("/result/protocolVersion")
            .and_then(|p| p.as_str())
        {
            self.session.lock().expect("session lock").protocol = Some(p.to_string());
        }
        let _ = self.out.send(v.to_string());
    }

    /// End the server session when the client goes away (best effort).
    async fn close_session(&self) {
        if self.session.lock().expect("session lock").id.is_none() {
            return;
        }
        if let Ok(req) = self
            .request(hyper::Method::DELETE)
            .body(Full::new(Bytes::new()))
        {
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(2), self.client.request(req))
                    .await;
        }
    }
}

/// Incremental parser for the `data:` payloads of a server-sent-events stream.
#[derive(Default)]
struct SseParser {
    buf: String,
}

impl SseParser {
    /// Feed a chunk; returns the data of every event completed by it.
    fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(&chunk.replace("\r\n", "\n"));
        let mut out = Vec::new();
        while let Some(end) = self.buf.find("\n\n") {
            let event: String = self.buf.drain(..end + 2).collect();
            if let Some(data) = event_data(&event) {
                out.push(data);
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<String> {
        let rest = std::mem::take(&mut self.buf);
        event_data(&rest).into_iter().collect()
    }
}

fn event_data(event: &str) -> Option<String> {
    let lines: Vec<&str> = event
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(|d| d.strip_prefix(' ').unwrap_or(d))
        .collect();
    let data = lines.join("\n");
    (!data.trim().is_empty()).then_some(data)
}

#[cfg(test)]
mod tests {
    use super::SseParser;

    #[test]
    fn sse_events_split_across_chunks() {
        let mut p = SseParser::default();
        assert!(p.push("id: 1\ndata: {\"a\":").is_empty());
        assert_eq!(
            p.push("1}\n\ndata:\n\n: ping\n\ndata: {\"b\""),
            vec!["{\"a\":1}"]
        );
        assert_eq!(p.push(":2}\r\n\r\n"), vec!["{\"b\":2}"]);
        assert!(p.finish().is_empty());
    }

    #[test]
    fn multi_line_data_and_unterminated_tail() {
        let mut p = SseParser::default();
        assert_eq!(p.push("data: [1,\ndata: 2]\n\n"), vec!["[1,\n2]"]);
        p.push("data: {\"c\":3}");
        assert_eq!(p.finish(), vec!["{\"c\":3}"]);
    }
}
