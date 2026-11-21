//! The HTTP client's send, split by risk. Both reach any URL this machine can,
//! including localhost and internal services an agent may not reach itself,
//! and DevsPro's local CA is trusted for `.test` sites.
//!
//! - `http_fetch` (GET / HEAD / OPTIONS) is Write rather than Read: a client
//!   granted only Read should not gain a way onto the network, but a safe
//!   method changes nothing, so it needs no approval.
//! - `http_send` (any method, with a body) is Exec: the whole request is the
//!   agent's own, and a POST / PUT / DELETE to a local service (a database's
//!   REST API, the Docker API, an admin endpoint) can change or delete data or
//!   run code there, so the user approves each call.

use super::super::registry::{block_on, parse, to_value, Tier, Tool};
use crate::modules::http_client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 300_000;
/// The command itself caps a body at 2 MB for the UI; an agent's context gets
/// far less unless it asks.
const DEFAULT_BODY_CHARS: usize = 20_000;
const MAX_BODY_CHARS: usize = 500_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchArgs {
    url: String,
    method: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    follow_redirects: Option<bool>,
    timeout_ms: Option<u64>,
    max_body_chars: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    method: String,
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    body: Option<String>,
    follow_redirects: Option<bool>,
    timeout_ms: Option<u64>,
    max_body_chars: Option<usize>,
}

fn common_properties() -> serde_json::Map<String, Value> {
    let props = json!({
        "url": { "type": "string", "description": "Full URL, e.g. `https://myapp.test/api/health`. A bare host gets `http://`." },
        "headers": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Request headers, name to value." },
        "follow_redirects": { "type": "boolean", "description": "Follow redirects (default true)." },
        "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_TIMEOUT_MS, "description": "Give up after this long (default 30000)." },
        "max_body_chars": { "type": "integer", "minimum": 0, "maximum": MAX_BODY_CHARS, "description": "Longest response body to return (default 20000); `truncated` says when it was cut." }
    });
    match props {
        Value::Object(map) => map,
        _ => unreachable!(),
    }
}

fn fetch_schema() -> Value {
    let mut props = common_properties();
    props.insert(
        "method".into(),
        json!({ "type": "string", "enum": ["GET", "HEAD", "OPTIONS"], "description": "Default GET." }),
    );
    json!({ "type": "object", "properties": props, "required": ["url"], "additionalProperties": false })
}

fn send_schema() -> Value {
    let mut props = common_properties();
    props.insert(
        "method".into(),
        json!({ "type": "string", "description": "Any HTTP method: GET, POST, PUT, PATCH, DELETE, ..." }),
    );
    props.insert("body".into(), json!({ "type": "string", "description": "Request body, sent as given (set Content-Type in headers)." }));
    json!({ "type": "object", "properties": props, "required": ["method", "url"], "additionalProperties": false })
}

#[allow(clippy::too_many_arguments)]
fn send(
    app: &tauri::AppHandle,
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
    body: Option<String>,
    follow_redirects: Option<bool>,
    timeout_ms: Option<u64>,
    max_body_chars: Option<usize>,
) -> Result<Value, String> {
    let mut response = block_on(http_client::http_send(
        app.clone(),
        method,
        url,
        headers.into_iter().collect(),
        body,
        follow_redirects.unwrap_or(true),
        timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).clamp(1, MAX_TIMEOUT_MS),
    ))?;
    let limit = max_body_chars.unwrap_or(DEFAULT_BODY_CHARS).min(MAX_BODY_CHARS);
    if let Some((cut, _)) = response.body.char_indices().nth(limit) {
        response.body.truncate(cut);
        response.truncated = true;
    }
    to_value(response)
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "http_fetch",
            title: "Fetch a URL (GET / HEAD / OPTIONS)",
            description: "Sends a GET, HEAD or OPTIONS request from this machine (localhost and `.test` sites \
                          included; DevsPro's local CA is trusted) and returns status, headers, body, size \
                          and time. For anything that changes data use http_send.",
            module: "http",
            tier: Tier::Write,
            input_schema: fetch_schema,
            handler: |app, args| {
                let a: FetchArgs = parse(args)?;
                let method = a.method.unwrap_or_else(|| "GET".into()).trim().to_ascii_uppercase();
                if !matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS") {
                    return Err(format!("http_fetch only sends GET, HEAD or OPTIONS; use http_send for {method}"));
                }
                send(app, method, a.url, a.headers, None, a.follow_redirects, a.timeout_ms, a.max_body_chars)
            },
        },
        Tool {
            name: "http_send",
            title: "Send an HTTP request",
            description: "Sends any HTTP request (POST, PUT, PATCH, DELETE...) with headers and a body from \
                          this machine, reaching localhost and internal services, and returns status, \
                          headers, body, size and time. It can change data wherever it points, so the user \
                          approves each call; use http_fetch for plain reads.",
            module: "http",
            tier: Tier::Exec,
            input_schema: send_schema,
            handler: |app, args| {
                let a: SendArgs = parse(args)?;
                send(app, a.method, a.url, a.headers, a.body, a.follow_redirects, a.timeout_ms, a.max_body_chars)
            },
        },
    ]
}
