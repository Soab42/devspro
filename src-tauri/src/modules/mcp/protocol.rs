//! MCP over newline-delimited JSON-RPC, as the bridge speaks it to an agent.
//!
//! Dual-era, as the spec allows:
//! - **2026-07-28** clients send `server/discover` first and put the version in
//!   every request's `_meta["io.modelcontextprotocol/protocolVersion"]`;
//!   results carry `resultType`.
//! - **Legacy** clients (2025-11-25 and older) send `initialize`, then plain
//!   requests. A request without the `_meta` version is served the legacy way
//!   (leniently, whether or not `initialize` came first).
//!
//! The session knows nothing about DevsPro itself: listing and calling tools
//! go through `Backend`, which the bridge implements by reading the database
//! and forwarding calls to the running app.

use serde_json::{json, Map, Value};

pub const MODERN_VERSIONS: [&str; 1] = ["2026-07-28"];
pub const LEGACY_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";

pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const PARSE_ERROR: i64 = -32700;
pub const UNSUPPORTED_VERSION: i64 = -32022;

/// Longest text a tool result may return before it is cut, so one call can't
/// flood the agent's context.
const MAX_RESULT_CHARS: usize = 100_000;

pub const INSTRUCTIONS: &str = "DevsPro is the local development environment manager on this machine: \
web server and HTTPS sites, Docker, databases, background workers, scheduled tasks, LLM trace collector, \
mail catcher, Redis, processes and more. Use these tools to see and change that environment instead of \
editing its files or running its commands yourself. Each tool belongs to one DevsPro module; the user \
decides which modules and which kinds of tools you may use. Destructive tools and tools that run commands \
ask the user to approve each call. If a call fails because DevsPro closed or restarted, check the current \
state with a list tool before retrying, since the first attempt may have completed.";

/// What a tool call came to.
#[derive(Debug, Clone, PartialEq)]
pub enum CallOutcome {
    Ok(Value),
    /// The tool ran and failed, or was refused: the agent sees the message.
    Failed(String),
    UnknownTool,
}

pub trait Backend {
    /// The `Tool` objects this client may see.
    fn list_tools(&mut self) -> Result<Vec<Value>, String>;
    fn call_tool(&mut self, name: &str, arguments: Value) -> CallOutcome;
}

pub struct Session<B: Backend> {
    backend: B,
}

impl<B: Backend> Session<B> {
    pub fn new(backend: B) -> Self {
        Session { backend }
    }

    /// The reply to one line from the agent, or None when none is owed (a
    /// notification, or a blank line).
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(error(Value::Null, PARSE_ERROR, &format!("invalid JSON: {e}"), None).to_string()),
        };
        // No id: a notification (initialized, cancelled…). Nothing to answer.
        let id = message.get("id")?.clone();
        let method = message.get("method").and_then(Value::as_str).unwrap_or_default();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        Some(self.handle(id, method, &params).to_string())
    }

    fn handle(&mut self, id: Value, method: &str, params: &Value) -> Value {
        if method == "initialize" {
            return ok(id, initialize_result(params));
        }
        let modern = match requested_version(params) {
            None => false,
            Some(v) if MODERN_VERSIONS.contains(&v.as_str()) => true,
            Some(v) => {
                return error(
                    id,
                    UNSUPPORTED_VERSION,
                    "Unsupported protocol version",
                    Some(json!({ "supported": MODERN_VERSIONS, "requested": v })),
                )
            }
        };
        let result = match method {
            "server/discover" => Ok(discover_result()),
            "ping" => Ok(json!({})),
            "tools/list" => match self.backend.list_tools() {
                Ok(tools) => {
                    let mut result = json!({ "tools": tools });
                    if modern {
                        result["ttlMs"] = json!(0);
                        result["cacheScope"] = json!("private");
                    }
                    Ok(result)
                }
                Err(e) => Err((INTERNAL_ERROR, e)),
            },
            "tools/call" => self.call(params),
            _ => Err((METHOD_NOT_FOUND, format!("Method not found: {method}"))),
        };
        match result {
            Ok(mut result) => {
                if modern || method == "server/discover" {
                    result["resultType"] = json!("complete");
                }
                ok(id, result)
            }
            Err((code, message)) => error(id, code, &message, None),
        }
    }

    fn call(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "tools/call needs a tool name".to_string()));
        };
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(v @ Value::Object(_)) => v.clone(),
            Some(_) => return Err((INVALID_PARAMS, "tool arguments must be an object".to_string())),
        };
        match self.backend.call_tool(name, arguments) {
            CallOutcome::Ok(value) => Ok(tool_result(&value, false)),
            CallOutcome::Failed(message) => Ok(tool_result(&Value::String(message), true)),
            CallOutcome::UnknownTool => Err((INVALID_PARAMS, format!("Unknown tool: {name}"))),
        }
    }
}

fn requested_version(params: &Value) -> Option<String> {
    params.get("_meta")?.get(VERSION_META)?.as_str().map(str::to_string)
}

fn server_info() -> Value {
    json!({ "name": "devspro", "title": "DevsPro", "version": env!("CARGO_PKG_VERSION") })
}

fn initialize_result(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
    // Same version back if we speak it, otherwise our newest legacy one; the
    // client decides whether it can live with that.
    let version = if LEGACY_VERSIONS.contains(&requested) { requested } else { LEGACY_VERSIONS[0] };
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": server_info(),
        "instructions": INSTRUCTIONS,
    })
}

fn discover_result() -> Value {
    json!({
        "supportedVersions": MODERN_VERSIONS,
        "capabilities": { "tools": {} },
        "_meta": { "io.modelcontextprotocol/serverInfo": server_info() },
        "instructions": INSTRUCTIONS,
        // What tools a client sees follows the user's settings, which can
        // change at any time, so nothing here is cached.
        "ttlMs": 0,
        "cacheScope": "private",
    })
}

/// A tool's value as MCP content: pretty JSON text (strings as they are).
fn tool_result(value: &Value, is_error: bool) -> Value {
    let mut text = match value {
        Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    if text.chars().count() > MAX_RESULT_CHARS {
        let total = text.chars().count();
        text = text.chars().take(MAX_RESULT_CHARS).collect();
        text.push_str(&format!(
            "\n… cut at {MAX_RESULT_CHARS} of {total} characters; ask for less (a smaller limit or a filter)"
        ));
    }
    let mut result = Map::new();
    result.insert("content".into(), json!([{ "type": "text", "text": text }]));
    result.insert("isError".into(), json!(is_error));
    Value::Object(result)
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({ "code": code, "message": message });
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": error })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        calls: Vec<(String, Value)>,
    }

    impl Backend for Fake {
        fn list_tools(&mut self) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "name": "workers_list", "inputSchema": { "type": "object" } })])
        }
        fn call_tool(&mut self, name: &str, arguments: Value) -> CallOutcome {
            self.calls.push((name.to_string(), arguments));
            match name {
                "workers_list" => CallOutcome::Ok(json!([{ "id": "w1" }])),
                "redis_flush_db" => CallOutcome::Failed("needs approval".into()),
                _ => CallOutcome::UnknownTool,
            }
        }
    }

    fn send(session: &mut Session<Fake>, message: Value) -> Value {
        serde_json::from_str(&session.handle_line(&message.to_string()).unwrap()).unwrap()
    }

    fn modern(method: &str, extra: Value) -> Value {
        let mut params = json!({ "_meta": { VERSION_META: "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} } });
        if let Value::Object(more) = extra {
            for (k, v) in more {
                params[k] = v;
            }
        }
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
    }

    #[test]
    fn legacy_initialize_negotiates_the_version() {
        let mut s = Session::new(Fake::default());
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}));
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(reply["result"]["serverInfo"]["name"], "devspro");
        assert!(reply["result"]["instructions"].as_str().unwrap().contains("DevsPro"));
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}));
        assert_eq!(reply["result"]["protocolVersion"], LEGACY_VERSIONS[0]);
    }

    #[test]
    fn modern_discover_and_list_carry_result_type() {
        let mut s = Session::new(Fake::default());
        let reply = send(&mut s, modern("server/discover", json!({})));
        assert_eq!(reply["result"]["resultType"], "complete");
        assert_eq!(reply["result"]["supportedVersions"][0], "2026-07-28");
        let reply = send(&mut s, modern("tools/list", json!({})));
        assert_eq!(reply["result"]["resultType"], "complete");
        assert_eq!(reply["result"]["ttlMs"], 0);
        assert_eq!(reply["result"]["tools"][0]["name"], "workers_list");
    }

    #[test]
    fn legacy_list_has_no_modern_fields() {
        let mut s = Session::new(Fake::default());
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}));
        assert!(reply["result"].get("resultType").is_none());
        assert!(reply["result"].get("ttlMs").is_none());
    }

    #[test]
    fn unsupported_modern_version_names_the_supported_ones() {
        let mut s = Session::new(Fake::default());
        let mut msg = modern("tools/list", json!({}));
        msg["params"]["_meta"][VERSION_META] = json!("2099-01-01");
        let reply = send(&mut s, msg);
        assert_eq!(reply["error"]["code"], UNSUPPORTED_VERSION);
        assert_eq!(reply["error"]["data"]["supported"][0], "2026-07-28");
    }

    #[test]
    fn calls_map_to_results_errors_and_unknown_tools() {
        let mut s = Session::new(Fake::default());
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"workers_list"}}));
        assert_eq!(reply["result"]["isError"], false);
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("w1"));

        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"redis_flush_db","arguments":{"db":0}}}));
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(reply["result"]["content"][0]["text"], "needs approval");

        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"nope"}}));
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);

        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"workers_list","arguments":[1]}}));
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);
        assert_eq!(s.backend.calls[0], ("workers_list".to_string(), json!({})));
    }

    #[test]
    fn notifications_blank_lines_and_unknown_methods() {
        let mut s = Session::new(Fake::default());
        assert!(s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        assert!(s.handle_line("  ").is_none());
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":8,"method":"resources/list"}));
        assert_eq!(reply["error"]["code"], METHOD_NOT_FOUND);
        let reply: Value = serde_json::from_str(&s.handle_line("{bad").unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], PARSE_ERROR);
    }

    #[test]
    fn huge_results_are_cut_with_a_note() {
        let big = "x".repeat(MAX_RESULT_CHARS + 50);
        let result = tool_result(&Value::String(big), false);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("cut at"));
        assert!(text.len() < MAX_RESULT_CHARS + 200);
    }

    #[test]
    fn replies_are_single_lines() {
        let mut s = Session::new(Fake::default());
        let line = s.handle_line(r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"workers_list"}}"#).unwrap();
        assert!(!line.contains('\n'), "stdio messages must not contain newlines");
    }
}
