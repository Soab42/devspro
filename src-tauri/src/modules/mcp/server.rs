//! The endpoint inside the app that the bridge forwards tool calls to. It is
//! DevsPro's own small API, not MCP: the bridge speaks MCP to the agent.
//!
//! - `GET  /v1/health` — "this is DevsPro and it's ready".
//! - `POST /v1/call`   — `{"tool": …, "arguments": {…}}` with the client's
//!   token as `Authorization: Bearer`; answers a `Reply`.
//!
//! Loopback only. Requests with an `Origin` header (a web page) or a `Host`
//! other than `127.0.0.1:<port>` (DNS rebinding) are refused before anything
//! else, and every call needs a paired client's token.

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::watch;

pub const HEALTH_PATH: &str = "/v1/health";
pub const CALL_PATH: &str = "/v1/call";
const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct CallRequest {
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
}

/// The answer to one call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Reply {
    Ok { value: Value },
    /// The tool ran and failed.
    ToolError { message: String },
    /// The policy refused the call.
    Denied { message: String },
    UnknownTool,
    /// No paired client has this token.
    Unauthorized,
}

/// Runs calls. The app's implementation lives in `mod.rs`; tests use a fake.
pub trait Backend: Send + Sync + 'static {
    /// Called on a blocking thread: tools may take their time.
    fn call(&self, token: &str, tool: &str, arguments: Value) -> Reply;
}

pub struct ServerHandle {
    pub port: u16,
    shutdown: watch::Sender<bool>,
}

impl ServerHandle {
    pub fn stop(self) {
        let _ = self.shutdown.send(true);
    }
}

/// Binds 127.0.0.1 on `port`, or the next free one of the following 20.
pub async fn start(port: u16, backend: Arc<dyn Backend>) -> std::io::Result<ServerHandle> {
    let mut last_error = None;
    let candidates: Vec<u16> =
        if port == 0 { vec![0] } else { (port..=port.saturating_add(20)).collect() };
    for candidate in candidates {
        match TcpListener::bind(("127.0.0.1", candidate)).await {
            Ok(listener) => {
                let port = listener.local_addr()?.port();
                let (shutdown, watcher) = watch::channel(false);
                tokio::spawn(accept_loop(listener, port, backend, watcher));
                return Ok(ServerHandle { port, shutdown });
            }
            Err(e) => last_error = Some(e),
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::Error::other("no port to bind")))
}

async fn accept_loop(listener: TcpListener, port: u16, backend: Arc<dyn Backend>, mut shutdown: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let backend = backend.clone();
                let mut shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req| {
                        let backend = backend.clone();
                        async move { Ok::<_, Infallible>(handle(req, port, backend).await) }
                    });
                    let conn = http1::Builder::new().serve_connection(TokioIo::new(stream), service);
                    tokio::pin!(conn);
                    tokio::select! {
                        _ = conn.as_mut() => {}
                        _ = shutdown.changed() => {
                            conn.as_mut().graceful_shutdown();
                            let _ = conn.await;
                        }
                    }
                });
            }
        }
    }
}

fn respond(status: StatusCode, body: Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn refuse(status: StatusCode, message: &str) -> Response<Full<Bytes>> {
    respond(status, json!({ "message": message }))
}

async fn handle(req: Request<Incoming>, port: u16, backend: Arc<dyn Backend>) -> Response<Full<Bytes>> {
    let headers = req.headers();
    if headers.contains_key(hyper::header::ORIGIN) {
        return refuse(StatusCode::FORBIDDEN, "browser requests are not accepted");
    }
    let host_ok = headers
        .get(hyper::header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h == format!("127.0.0.1:{port}"));
    if !host_ok {
        return refuse(StatusCode::FORBIDDEN, "unexpected Host");
    }
    match (req.method(), req.uri().path()) {
        (&Method::GET, HEALTH_PATH) => {
            respond(StatusCode::OK, json!({ "app": "devspro", "pid": std::process::id() }))
        }
        (&Method::POST, CALL_PATH) => {
            let token = headers
                .get(hyper::header::AUTHORIZATION)
                .and_then(|h| h.to_str().ok())
                .and_then(|h| h.strip_prefix("Bearer "))
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            if token.is_empty() {
                return respond(StatusCode::UNAUTHORIZED, serde_json::to_value(Reply::Unauthorized).unwrap_or_default());
            }
            let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
                Ok(collected) => collected.to_bytes(),
                Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "request too large"),
            };
            let call: CallRequest = match serde_json::from_slice(&body) {
                Ok(call) => call,
                Err(e) => return refuse(StatusCode::BAD_REQUEST, &format!("invalid request: {e}")),
            };
            let reply = tokio::task::spawn_blocking(move || backend.call(&token, &call.tool, call.arguments))
                .await
                .unwrap_or_else(|e| Reply::ToolError { message: format!("the tool crashed: {e}") });
            let status = if reply == Reply::Unauthorized { StatusCode::UNAUTHORIZED } else { StatusCode::OK };
            respond(status, serde_json::to_value(reply).unwrap_or_default())
        }
        _ => refuse(StatusCode::NOT_FOUND, "not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::http;
    use super::*;
    use std::time::Duration;

    struct Fake;

    impl Backend for Fake {
        fn call(&self, token: &str, tool: &str, arguments: Value) -> Reply {
            if token != "good" {
                return Reply::Unauthorized;
            }
            match tool {
                "echo" => Reply::Ok { value: arguments },
                "fails" => Reply::ToolError { message: "boom".into() },
                _ => Reply::UnknownTool,
            }
        }
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    /// The real server and the bridge's real client, over a real socket.
    #[test]
    fn calls_go_through_with_a_token_and_are_refused_without() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake))).unwrap();
        let port = handle.port;
        let timeout = Duration::from_secs(5);

        assert!(http::health(port, timeout));

        let reply = http::call(port, "good", "echo", json!({"a": 1}), timeout).unwrap();
        assert_eq!(reply, Reply::Ok { value: json!({"a": 1}) });
        assert_eq!(http::call(port, "good", "fails", json!({}), timeout).unwrap(), Reply::ToolError { message: "boom".into() });
        assert_eq!(http::call(port, "good", "nope", json!({}), timeout).unwrap(), Reply::UnknownTool);
        assert_eq!(http::call(port, "bad", "echo", json!({}), timeout).unwrap(), Reply::Unauthorized);

        handle.stop();
        drop(rt);
    }

    #[test]
    fn browser_and_rebinding_requests_are_refused() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake))).unwrap();
        let port = handle.port;
        let body = br#"{"tool":"echo","arguments":{}}"#;
        let with_origin = http::raw(port, "POST", CALL_PATH, &[("Host", &format!("127.0.0.1:{port}")), ("Origin", "https://evil.example"), ("Authorization", "Bearer good")], body, Duration::from_secs(5)).unwrap();
        assert_eq!(with_origin.0, 403);
        let rebound = http::raw(port, "POST", CALL_PATH, &[("Host", &format!("evil.example:{port}")), ("Authorization", "Bearer good")], body, Duration::from_secs(5)).unwrap();
        assert_eq!(rebound.0, 403);
        let no_token = http::raw(port, "POST", CALL_PATH, &[("Host", &format!("127.0.0.1:{port}"))], body, Duration::from_secs(5)).unwrap();
        assert_eq!(no_token.0, 401);
        handle.stop();
        drop(rt);
    }

    #[test]
    fn a_taken_port_moves_to_the_next() {
        run(async {
            let first = start(0, Arc::new(Fake)).await.unwrap();
            let second = start(first.port, Arc::new(Fake)).await.unwrap();
            assert_ne!(first.port, second.port);
            first.stop();
            second.stop();
        });
    }
}
