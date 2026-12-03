//! The endpoint inside the app that the bridge forwards tool calls to. It is
//! DevsPro's own small API, not MCP: the bridge speaks MCP to the agent.
//!
//! - `GET  /v1/health`   — "this is DevsPro and it's ready".
//! - `POST /v1/call`     — `{"tool": …, "arguments": {…}}` with the client's
//!   token as `Authorization: Bearer`; answers a `Reply`.
//! - `POST /v1/resource` — `{"uri": …}`, the same way.
//! - `POST /mcp`         — only with *direct HTTP* on (Advanced, off by
//!   default): MCP itself over Streamable HTTP, for agents that can't start
//!   the bridge. JSON responses only, no SSE and no sessions.
//!
//! Loopback only. Requests with an `Origin` header (a web page) or a `Host`
//! other than `127.0.0.1:<port>` (DNS rebinding) are refused before anything
//! else, and every call needs a paired client's token.

use super::protocol::{self, CallOutcome, ResourceOutcome};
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
pub const RESOURCE_PATH: &str = "/v1/resource";
pub const MCP_PATH: &str = "/mcp";
const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct CallRequest {
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ResourceRequest {
    pub uri: String,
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
    /// No resource has this URI.
    UnknownResource,
    /// No paired client has this token.
    Unauthorized,
}

const REVOKED: &str = "this agent's access to DevsPro was revoked or replaced; pair it again in DevsPro → MCP Server";

impl Reply {
    /// What a tool call came to, for the MCP session.
    pub fn into_call_outcome(self) -> CallOutcome {
        match self {
            Reply::Ok { value } => CallOutcome::Ok(value),
            Reply::ToolError { message } | Reply::Denied { message } => CallOutcome::Failed(message),
            Reply::UnknownTool | Reply::UnknownResource => CallOutcome::UnknownTool,
            Reply::Unauthorized => CallOutcome::Failed(REVOKED.into()),
        }
    }

    /// What a resource read came to; `mime_type` is the resource's.
    pub fn into_resource_outcome(self, mime_type: &str) -> ResourceOutcome {
        match self {
            Reply::Ok { value } => ResourceOutcome::Ok { mime_type: mime_type.to_string(), value },
            Reply::ToolError { message } | Reply::Denied { message } => ResourceOutcome::Failed(message),
            Reply::UnknownTool | Reply::UnknownResource => ResourceOutcome::NotFound,
            Reply::Unauthorized => ResourceOutcome::Failed(REVOKED.into()),
        }
    }
}

/// Runs calls. The app's implementation lives in `mod.rs`; tests use a fake.
pub trait Backend: Send + Sync + 'static {
    /// Called on a blocking thread: tools may take their time.
    fn call(&self, token: &str, tool: &str, arguments: Value) -> Reply;
    /// A resource read, under the same rules as the call of its read tool.
    /// On a blocking thread too.
    fn read_resource(&self, token: &str, uri: &str) -> Reply;
    /// Whether `/mcp` is served (the user's *direct HTTP* setting), asked on
    /// every request so switching it needs no restart.
    fn direct_http(&self) -> bool;
    /// Whether a paired, active client has this token.
    fn authorized(&self, token: &str) -> bool;
    /// One MCP message from a direct-HTTP client, already authorized and its
    /// headers checked; the reply, or None for a notification. On a blocking
    /// thread.
    fn mcp(&self, token: &str, message: &str) -> Option<String>;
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
            let Some(token) = bearer(headers) else {
                return respond(StatusCode::UNAUTHORIZED, serde_json::to_value(Reply::Unauthorized).unwrap_or_default());
            };
            let body = match read_body(req).await {
                Ok(body) => body,
                Err(response) => return response,
            };
            let call: CallRequest = match serde_json::from_slice(&body) {
                Ok(call) => call,
                Err(e) => return refuse(StatusCode::BAD_REQUEST, &format!("invalid request: {e}")),
            };
            reply(tokio::task::spawn_blocking(move || backend.call(&token, &call.tool, call.arguments)).await)
        }
        (&Method::POST, RESOURCE_PATH) => {
            let Some(token) = bearer(headers) else {
                return respond(StatusCode::UNAUTHORIZED, serde_json::to_value(Reply::Unauthorized).unwrap_or_default());
            };
            let body = match read_body(req).await {
                Ok(body) => body,
                Err(response) => return response,
            };
            let read: ResourceRequest = match serde_json::from_slice(&body) {
                Ok(read) => read,
                Err(e) => return refuse(StatusCode::BAD_REQUEST, &format!("invalid request: {e}")),
            };
            reply(tokio::task::spawn_blocking(move || backend.read_resource(&token, &read.uri)).await)
        }
        (_, MCP_PATH) => handle_mcp(req, backend).await,
        _ => refuse(StatusCode::NOT_FOUND, "not found"),
    }
}

fn bearer(headers: &hyper::HeaderMap) -> Option<String> {
    headers
        .get(hyper::header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

async fn read_body(req: Request<Incoming>) -> Result<Bytes, Response<Full<Bytes>>> {
    match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(collected) => Ok(collected.to_bytes()),
        Err(_) => Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, "request too large")),
    }
}

fn reply(outcome: Result<Reply, tokio::task::JoinError>) -> Response<Full<Bytes>> {
    let reply = outcome.unwrap_or_else(|e| Reply::ToolError { message: format!("the tool crashed: {e}") });
    let status = if reply == Reply::Unauthorized { StatusCode::UNAUTHORIZED } else { StatusCode::OK };
    respond(status, serde_json::to_value(reply).unwrap_or_default())
}

// ---------------------------------------------------------------------------
// Direct HTTP: MCP Streamable HTTP at /mcp
// ---------------------------------------------------------------------------

const INVALID_REQUEST: i64 = -32600;

/// `/mcp`. Stateless: every POST carries one JSON-RPC message and gets one
/// JSON answer; the session (`protocol::Session`) is the bridge's, with the
/// app's backend behind it. Origin and Host were checked by `handle`.
async fn handle_mcp(req: Request<Incoming>, backend: Arc<dyn Backend>) -> Response<Full<Bytes>> {
    // Off: as if there were no such endpoint.
    if !backend.direct_http() {
        return refuse(StatusCode::NOT_FOUND, "not found");
    }
    if req.method() != Method::POST {
        // No server-initiated SSE stream (GET) and no sessions to end
        // (DELETE): 405, as both spec eras allow.
        let mut response = refuse(StatusCode::METHOD_NOT_ALLOWED, "only POST is supported");
        response.headers_mut().insert(hyper::header::ALLOW, hyper::header::HeaderValue::from_static("POST"));
        return response;
    }
    let unauthorized = || {
        let mut response = refuse(StatusCode::UNAUTHORIZED, "a paired agent's token is needed: Authorization: Bearer <token>");
        response.headers_mut().insert(hyper::header::WWW_AUTHENTICATE, hyper::header::HeaderValue::from_static("Bearer"));
        response
    };
    let Some(token) = bearer(req.headers()) else {
        return unauthorized();
    };
    let check = backend.clone();
    let checked = token.clone();
    if !tokio::task::spawn_blocking(move || check.authorized(&checked)).await.unwrap_or(false) {
        return unauthorized();
    }
    let headers = req.headers().clone();
    let body = match read_body(req).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let rpc_error = |status, id: Value, code, message: &str| respond(status, protocol::error(id, code, message, None));
    let Ok(text) = String::from_utf8(body.to_vec()) else {
        return rpc_error(StatusCode::BAD_REQUEST, Value::Null, protocol::PARSE_ERROR, "the body isn't UTF-8");
    };
    let message: Value = match serde_json::from_str(&text) {
        Ok(message) => message,
        Err(e) => return rpc_error(StatusCode::BAD_REQUEST, Value::Null, protocol::PARSE_ERROR, &format!("invalid JSON: {e}")),
    };
    if !message.is_object() {
        // Batches went away in 2025-06-18.
        return rpc_error(StatusCode::BAD_REQUEST, Value::Null, INVALID_REQUEST, "send one JSON-RPC message per request");
    }
    // A notification (initialized, cancelled), or a response, which we never
    // asked for: accepted, nothing to answer.
    if message.get("id").is_none() || message.get("method").is_none() {
        return accepted();
    }
    if let Err((status, error)) = check_mcp_headers(&headers, &message) {
        return respond(status, error);
    }
    let modern = protocol::requested_version(message.get("params").unwrap_or(&Value::Null)).is_some();
    let answer = tokio::task::spawn_blocking(move || backend.mcp(&token, &text)).await;
    let answer: Value = match answer {
        Ok(Some(answer)) => serde_json::from_str(&answer).unwrap_or_default(),
        Ok(None) => return accepted(),
        Err(e) => protocol::error(
            message["id"].clone(),
            protocol::INTERNAL_ERROR,
            &format!("the request crashed: {e}"),
            None,
        ),
    };
    let status = match answer["error"]["code"].as_i64() {
        Some(protocol::UNSUPPORTED_VERSION) => StatusCode::BAD_REQUEST,
        // 2026-07-28: an unknown method is a 404 carrying the JSON-RPC error,
        // which tells it apart from a server without this endpoint.
        Some(protocol::METHOD_NOT_FOUND) if modern => StatusCode::NOT_FOUND,
        _ => StatusCode::OK,
    };
    respond(status, answer)
}

fn accepted() -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::ACCEPTED)
        .body(Full::new(Bytes::new()))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

/// Streamable HTTP's header rules, by era:
/// - **2026-07-28** (the body has `_meta` protocolVersion): `MCP-Protocol-Version`
///   and `Mcp-Method` must be there and match the body, and so must
///   `Mcp-Name` for `tools/call`, `prompts/get` and `resources/read`;
///   otherwise 400 with HeaderMismatch.
/// - **Legacy**: `MCP-Protocol-Version`, when sent, must be a version we
///   speak (400 otherwise). Clients before 2025-06-18 don't send it, which
///   the spec says to take as 2025-03-26: accepted.
fn check_mcp_headers(headers: &hyper::HeaderMap, message: &Value) -> Result<(), (StatusCode, Value)> {
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let method = message["method"].as_str().unwrap_or_default();
    let params = message.get("params").unwrap_or(&Value::Null);
    let mismatch = |what: &str| {
        Err((
            StatusCode::BAD_REQUEST,
            protocol::error(id.clone(), protocol::HEADER_MISMATCH, &format!("Header mismatch: {what}"), None),
        ))
    };
    // Header values that aren't visible ASCII are malformed.
    let header = |name: &str| -> Result<Option<String>, ()> {
        match headers.get(name) {
            None => Ok(None),
            Some(value) => value.to_str().map(|v| Some(v.trim().to_string())).map_err(|_| ()),
        }
    };
    let Ok(version_header) = header("mcp-protocol-version") else {
        return mismatch("MCP-Protocol-Version is malformed");
    };
    let Some(body_version) = protocol::requested_version(params) else {
        return match version_header.as_deref() {
            None => Ok(()),
            Some(v) if protocol::LEGACY_VERSIONS.contains(&v) => Ok(()),
            Some(v) if protocol::MODERN_VERSIONS.contains(&v) => {
                mismatch(&format!("MCP-Protocol-Version is {v} but the body's _meta has no protocol version"))
            }
            Some(v) => Err((
                StatusCode::BAD_REQUEST,
                protocol::error(
                    id.clone(),
                    INVALID_REQUEST,
                    &format!("Unsupported MCP-Protocol-Version: {v}"),
                    Some(json!({ "supported": protocol::LEGACY_VERSIONS })),
                ),
            )),
        };
    };
    if version_header.as_deref() != Some(body_version.as_str()) {
        return mismatch(&format!("MCP-Protocol-Version must be {body_version}, as in the body's _meta"));
    }
    match header("mcp-method") {
        Ok(Some(m)) if m == method => {}
        _ => return mismatch(&format!("Mcp-Method must be {method}")),
    }
    let name_field = match method {
        "tools/call" | "prompts/get" => "name",
        "resources/read" => "uri",
        _ => return Ok(()),
    };
    let body_name = params[name_field].as_str().unwrap_or_default();
    match header("mcp-name").map(|v| v.and_then(|v| decode_header_value(&v))) {
        Ok(Some(name)) if name == body_name => Ok(()),
        _ => mismatch(&format!("Mcp-Name must be the params.{name_field} of the body")),
    }
}

/// A header value as sent: plain, or `=?base64?…?=` for values that aren't
/// plain ASCII. None when the base64 is broken.
fn decode_header_value(value: &str) -> Option<String> {
    use base64::Engine;
    match value.strip_prefix("=?base64?").and_then(|v| v.strip_suffix("?=")) {
        Some(encoded) => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).ok()?;
            String::from_utf8(bytes).ok()
        }
        None => Some(value.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::http;
    use super::*;
    use std::time::Duration;

    struct Fake {
        direct_http: bool,
    }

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
        fn read_resource(&self, token: &str, uri: &str) -> Reply {
            if token != "good" {
                return Reply::Unauthorized;
            }
            match uri {
                "devspro://workers/w1/log" => Reply::Ok { value: json!("line 1") },
                "devspro://workers/off/log" => Reply::Denied { message: "switched off".into() },
                _ => Reply::UnknownResource,
            }
        }
        fn direct_http(&self) -> bool {
            self.direct_http
        }
        fn authorized(&self, token: &str) -> bool {
            token == "good"
        }
        fn mcp(&self, token: &str, message: &str) -> Option<String> {
            protocol::Session::new(Session { token: token.to_string() }).handle_line(message)
        }
    }

    /// The MCP session behind the fake `/mcp`.
    struct Session {
        token: String,
    }

    impl protocol::Backend for Session {
        fn list_tools(&mut self) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "name": "echo", "inputSchema": { "type": "object" } })])
        }
        fn call_tool(&mut self, name: &str, arguments: Value) -> CallOutcome {
            Fake { direct_http: true }.call(&self.token, name, arguments).into_call_outcome()
        }
        fn list_prompts(&mut self) -> Result<Vec<Value>, String> {
            Ok(Vec::new())
        }
        fn get_prompt(&mut self, _name: &str, _arguments: &Value) -> Result<Value, (i64, String)> {
            Err((protocol::INVALID_PARAMS, "Unknown prompt".into()))
        }
        fn list_resource_templates(&mut self) -> Result<Vec<Value>, String> {
            Ok(Vec::new())
        }
        fn read_resource(&mut self, uri: &str) -> ResourceOutcome {
            Fake { direct_http: true }.read_resource(&self.token, uri).into_resource_outcome("text/plain")
        }
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    /// The real server and the bridge's real client, over a real socket.
    #[test]
    fn calls_go_through_with_a_token_and_are_refused_without() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake { direct_http: false }))).unwrap();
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
        let handle = rt.block_on(start(0, Arc::new(Fake { direct_http: false }))).unwrap();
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
            let first = start(0, Arc::new(Fake { direct_http: false })).await.unwrap();
            let second = start(first.port, Arc::new(Fake { direct_http: false })).await.unwrap();
            assert_ne!(first.port, second.port);
            first.stop();
            second.stop();
        });
    }

    #[test]
    fn resources_are_read_with_a_token() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake { direct_http: false }))).unwrap();
        let port = handle.port;
        let timeout = Duration::from_secs(5);
        assert_eq!(http::resource(port, "good", "devspro://workers/w1/log", timeout).unwrap(), Reply::Ok { value: json!("line 1") });
        assert_eq!(http::resource(port, "good", "devspro://x", timeout).unwrap(), Reply::UnknownResource);
        assert_eq!(http::resource(port, "bad", "devspro://workers/w1/log", timeout).unwrap(), Reply::Unauthorized);
        handle.stop();
        drop(rt);
    }

    /// `/mcp` over a real socket: status, JSON-RPC body.
    struct Mcp {
        port: u16,
    }

    impl Mcp {
        fn send(&self, method: &str, headers: &[(&str, &str)], body: &Value) -> (u16, Value) {
            let host = format!("127.0.0.1:{}", self.port);
            let mut all = vec![("Host", host.as_str()), ("Accept", "application/json, text/event-stream")];
            all.extend_from_slice(headers);
            let body = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
            let (status, body) = http::raw(self.port, method, MCP_PATH, &all, &body, Duration::from_secs(5)).unwrap();
            (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
        }

        fn post(&self, headers: &[(&str, &str)], body: Value) -> (u16, Value) {
            let mut all = vec![("Authorization", "Bearer good"), ("Content-Type", "application/json")];
            all.extend_from_slice(headers);
            self.send("POST", &all, &body)
        }
    }

    fn modern(method: &str, params: Value) -> Value {
        let mut params = if params.is_null() { json!({}) } else { params };
        params["_meta"] = json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28" });
        json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    }

    #[test]
    fn mcp_is_not_there_while_direct_http_is_off() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake { direct_http: false }))).unwrap();
        let mcp = Mcp { port: handle.port };
        let (status, _) = mcp.post(&[], json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}));
        assert_eq!(status, 404);
        handle.stop();
        drop(rt);
    }

    #[test]
    fn mcp_checks_origin_host_token_and_method() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake { direct_http: true }))).unwrap();
        let port = handle.port;
        let mcp = Mcp { port };
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}});

        let (status, _) = mcp.post(&[("Origin", "https://evil.example")], init.clone());
        assert_eq!(status, 403);
        let rebound = http::raw(port, "POST", MCP_PATH, &[("Host", &format!("localhost.evil:{port}")), ("Authorization", "Bearer good")], init.to_string().as_bytes(), Duration::from_secs(5)).unwrap();
        assert_eq!(rebound.0, 403);
        let (status, _) = mcp.send("POST", &[], &init);
        assert_eq!(status, 401, "no token");
        let (status, _) = mcp.send("POST", &[("Authorization", "Bearer bad")], &init);
        assert_eq!(status, 401, "unknown token");
        let (status, _) = mcp.send("GET", &[("Authorization", "Bearer good")], &Value::Null);
        assert_eq!(status, 405);
        let (status, _) = mcp.send("DELETE", &[("Authorization", "Bearer good")], &Value::Null);
        assert_eq!(status, 405);
        let (status, body) = mcp.post(&[], json!([init]));
        assert_eq!((status, body["error"]["code"].clone()), (400, json!(INVALID_REQUEST)), "no batches");
        let (status, body) = mcp.post(&[], Value::String("{".into()));
        assert_eq!(status, 400);
        assert!(body.is_null() || body["error"].is_object());
        handle.stop();
        drop(rt);
    }

    #[test]
    fn mcp_serves_legacy_clients() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake { direct_http: true }))).unwrap();
        let mcp = Mcp { port: handle.port };

        let (status, body) = mcp.post(&[], json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        assert_eq!((status, body["result"]["protocolVersion"].clone()), (200, json!("2025-11-25")));
        let (status, body) = mcp.post(&[], json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        assert_eq!((status, body), (202, Value::Null));
        // Before 2025-06-18 there was no header: taken as 2025-03-26.
        let (status, body) = mcp.post(&[], json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        assert_eq!((status, body["result"]["tools"][0]["name"].clone()), (200, json!("echo")));
        let (status, body) = mcp.post(&[("MCP-Protocol-Version", "2025-06-18")], json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"echo","arguments":{"a":1}}}));
        assert_eq!((status, body["result"]["isError"].clone()), (200, json!(false)));
        let (status, _) = mcp.post(&[("MCP-Protocol-Version", "1999-01-01")], json!({"jsonrpc":"2.0","id":4,"method":"tools/list"}));
        assert_eq!(status, 400);
        let (status, body) = mcp.post(&[("MCP-Protocol-Version", "2026-07-28")], json!({"jsonrpc":"2.0","id":5,"method":"tools/list"}));
        assert_eq!((status, body["error"]["code"].clone()), (400, json!(protocol::HEADER_MISMATCH)));
        // An unknown method is a JSON-RPC error with 200 in the legacy era.
        let (status, body) = mcp.post(&[], json!({"jsonrpc":"2.0","id":6,"method":"nope"}));
        assert_eq!((status, body["error"]["code"].clone()), (200, json!(protocol::METHOD_NOT_FOUND)));
        handle.stop();
        drop(rt);
    }

    #[test]
    fn mcp_validates_modern_headers() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let handle = rt.block_on(start(0, Arc::new(Fake { direct_http: true }))).unwrap();
        let mcp = Mcp { port: handle.port };
        let version = ("MCP-Protocol-Version", "2026-07-28");

        let (status, body) = mcp.post(&[version, ("Mcp-Method", "tools/list")], modern("tools/list", Value::Null));
        assert_eq!((status, body["result"]["resultType"].clone()), (200, json!("complete")));
        let (status, body) = mcp.post(&[("Mcp-Method", "tools/list")], modern("tools/list", Value::Null));
        assert_eq!((status, body["error"]["code"].clone()), (400, json!(protocol::HEADER_MISMATCH)), "version header missing");
        assert_eq!(body["id"], 7);
        let (status, _) = mcp.post(&[("MCP-Protocol-Version", "2025-11-25"), ("Mcp-Method", "tools/list")], modern("tools/list", Value::Null));
        assert_eq!(status, 400, "version header differs from the body");
        let (status, _) = mcp.post(&[version], modern("tools/list", Value::Null));
        assert_eq!(status, 400, "Mcp-Method missing");
        let (status, _) = mcp.post(&[version, ("Mcp-Method", "tools/call")], modern("tools/list", Value::Null));
        assert_eq!(status, 400, "Mcp-Method differs");

        let call = modern("tools/call", json!({ "name": "echo", "arguments": { "a": 1 } }));
        let (status, body) = mcp.post(&[version, ("Mcp-Method", "tools/call"), ("Mcp-Name", "echo")], call.clone());
        assert_eq!((status, body["result"]["isError"].clone()), (200, json!(false)));
        let (status, _) = mcp.post(&[version, ("Mcp-Method", "tools/call")], call.clone());
        assert_eq!(status, 400, "Mcp-Name missing");
        let (status, _) = mcp.post(&[version, ("Mcp-Method", "tools/call"), ("Mcp-Name", "fails")], call.clone());
        assert_eq!(status, 400, "Mcp-Name differs");
        // "echo" in the base64 form clients use for values that aren't plain ASCII.
        let (status, _) = mcp.post(&[version, ("Mcp-Method", "tools/call"), ("Mcp-Name", "=?base64?ZWNobw==?=")], call);
        assert_eq!(status, 200);

        let read = modern("resources/read", json!({ "uri": "devspro://workers/w1/log" }));
        let (status, body) = mcp.post(&[version, ("Mcp-Method", "resources/read"), ("Mcp-Name", "devspro://workers/w1/log")], read);
        assert_eq!((status, body["result"]["contents"][0]["text"].clone()), (200, json!("line 1")));
        let read = modern("resources/read", json!({ "uri": "devspro://workers/off/log" }));
        let (status, body) = mcp.post(&[version, ("Mcp-Method", "resources/read"), ("Mcp-Name", "devspro://workers/off/log")], read);
        assert_eq!((status, body["error"]["message"].clone()), (200, json!("switched off")));

        let (status, body) = mcp.post(&[version, ("Mcp-Method", "nope")], modern("nope", Value::Null));
        assert_eq!((status, body["error"]["code"].clone()), (404, json!(protocol::METHOD_NOT_FOUND)));
        let mut future = modern("tools/list", Value::Null);
        future["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
        let (status, body) = mcp.post(&[("MCP-Protocol-Version", "2099-01-01"), ("Mcp-Method", "tools/list")], future);
        assert_eq!((status, body["error"]["code"].clone()), (400, json!(protocol::UNSUPPORTED_VERSION)));
        handle.stop();
        drop(rt);
    }

    #[test]
    fn header_values_decode() {
        assert_eq!(decode_header_value("plain"), Some("plain".into()));
        assert_eq!(decode_header_value("=?base64?SGVsbG8sIOS4lueVjA==?="), Some("Hello, 世界".into()));
        assert_eq!(decode_header_value("=?base64?***?="), None);
    }
}
