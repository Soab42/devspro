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
//! The session knows nothing about DevsPro itself: listing and calling tools,
//! prompts and resources go through `Backend`, which the bridge implements by
//! reading the database and forwarding calls to the running app, and the app
//! implements for direct HTTP (`server.rs`, `/mcp`).

use serde_json::{json, Map, Value};

pub const MODERN_VERSIONS: [&str; 1] = ["2026-07-28"];
pub const LEGACY_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_META: &str = "io.modelcontextprotocol/protocolVersion";

pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const PARSE_ERROR: i64 = -32700;
pub const UNSUPPORTED_VERSION: i64 = -32022;
/// Streamable HTTP (2026-07-28): a mirrored header is missing or doesn't
/// match the body.
pub const HEADER_MISMATCH: i64 = -32020;
/// "Resource not found" before 2026-07-28, which uses INVALID_PARAMS.
pub const LEGACY_RESOURCE_NOT_FOUND: i64 = -32002;

/// Longest text a tool result may return before it is cut, so one call can't
/// flood the agent's context.
const MAX_RESULT_CHARS: usize = 100_000;

pub const INSTRUCTIONS: &str = "DevsPro is the local development environment manager on this machine: \
web server and HTTPS sites, Docker, databases, background workers, scheduled tasks, LLM trace collector, \
mail catcher, Redis, processes and more. For anything in that environment, use these tools first instead of \
running shell commands or editing its files yourself; use the shell only when no tool covers it or a call \
fails. Each tool belongs to one DevsPro module; the user \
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
    /// The call itself is malformed (a grouped tool's unknown action): a
    /// JSON-RPC invalid-params error with this message.
    InvalidParams(String),
}

/// What reading a resource came to.
#[derive(Debug, Clone, PartialEq)]
pub enum ResourceOutcome {
    Ok { mime_type: String, value: Value },
    /// Refused, or the tool behind it failed: the agent sees the message.
    Failed(String),
    NotFound,
}

pub trait Backend {
    /// The server's `instructions` for this client.
    fn instructions(&mut self) -> String {
        INSTRUCTIONS.to_string()
    }
    /// The `Tool` objects this client may see.
    fn list_tools(&mut self) -> Result<Vec<Value>, String>;
    fn call_tool(&mut self, name: &str, arguments: Value) -> CallOutcome;
    /// The `Prompt` objects this client may see.
    fn list_prompts(&mut self) -> Result<Vec<Value>, String>;
    /// A `GetPromptResult`, or a JSON-RPC error code and message.
    fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<Value, (i64, String)>;
    /// The `ResourceTemplate` objects this client may see.
    fn list_resource_templates(&mut self) -> Result<Vec<Value>, String>;
    fn read_resource(&mut self, uri: &str) -> ResourceOutcome;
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
            let instructions = self.backend.instructions();
            return ok(id, initialize_result(params, &instructions));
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
        // What a client sees follows the user's settings, which can change
        // at any time, so lists aren't cached (2026-07-28 caching hints).
        let listed = |key: &str, items: Result<Vec<Value>, String>| match items {
            Ok(items) => {
                let mut result = json!({ key: items });
                if modern {
                    result["ttlMs"] = json!(0);
                    result["cacheScope"] = json!("private");
                }
                Ok(result)
            }
            Err(e) => Err((INTERNAL_ERROR, e)),
        };
        let result = match method {
            "server/discover" => Ok(discover_result(&self.backend.instructions())),
            "ping" => Ok(json!({})),
            "tools/list" => listed("tools", self.backend.list_tools()),
            "tools/call" => self.call(params),
            "prompts/list" => listed("prompts", self.backend.list_prompts()),
            "prompts/get" => match params.get("name").and_then(Value::as_str) {
                Some(name) => self.backend.get_prompt(name, params.get("arguments").unwrap_or(&Value::Null)),
                None => Err((INVALID_PARAMS, "prompts/get needs a prompt name".to_string())),
            },
            // No fixed resources: they are reached through templates.
            "resources/list" => listed("resources", Ok(Vec::new())),
            "resources/templates/list" => listed("resourceTemplates", self.backend.list_resource_templates()),
            "resources/read" => match self.read(params, modern) {
                Ok(result) => Ok(result),
                Err((code, message, data)) => return error(id, code, &message, data),
            },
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

    fn read(&mut self, params: &Value, modern: bool) -> Result<Value, (i64, String, Option<Value>)> {
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            return Err((INVALID_PARAMS, "resources/read needs a uri".to_string(), None));
        };
        match self.backend.read_resource(uri) {
            ResourceOutcome::Ok { mime_type, value } => Ok(json!({
                "contents": [{ "uri": uri, "mimeType": mime_type, "text": capped_text(&value) }],
            })),
            // A read result has no error flag as a tool result has, so a
            // refusal is a JSON-RPC error carrying the reason.
            ResourceOutcome::Failed(message) => Err((INTERNAL_ERROR, message, None)),
            ResourceOutcome::NotFound => Err((
                if modern { INVALID_PARAMS } else { LEGACY_RESOURCE_NOT_FOUND },
                "Resource not found".to_string(),
                Some(json!({ "uri": uri })),
            )),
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
            CallOutcome::InvalidParams(message) => Err((INVALID_PARAMS, message)),
        }
    }
}

pub fn requested_version(params: &Value) -> Option<String> {
    params.get("_meta")?.get(VERSION_META)?.as_str().map(str::to_string)
}

fn server_info() -> Value {
    json!({ "name": "devspro", "title": "DevsPro", "version": env!("CARGO_PKG_VERSION") })
}

fn initialize_result(params: &Value, instructions: &str) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
    // Same version back if we speak it, otherwise our newest legacy one; the
    // client decides whether it can live with that.
    let version = if LEGACY_VERSIONS.contains(&requested) { requested } else { LEGACY_VERSIONS[0] };
    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": { "listChanged": false },
            "prompts": { "listChanged": false },
            "resources": { "subscribe": false, "listChanged": false },
        },
        "serverInfo": server_info(),
        "instructions": instructions,
    })
}

fn discover_result(instructions: &str) -> Value {
    json!({
        "supportedVersions": MODERN_VERSIONS,
        "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
        "_meta": { "io.modelcontextprotocol/serverInfo": server_info() },
        "instructions": instructions,
        // What tools a client sees follows the user's settings, which can
        // change at any time, so nothing here is cached.
        "ttlMs": 0,
        "cacheScope": "private",
    })
}

/// A tool's value as MCP content: pretty JSON text (strings as they are).
fn tool_result(value: &Value, is_error: bool) -> Value {
    let mut result = Map::new();
    result.insert("content".into(), json!([{ "type": "text", "text": capped_text(value) }]));
    result.insert("isError".into(), json!(is_error));
    Value::Object(result)
}

/// A value as text for the agent, cut so one call can't flood its context.
fn capped_text(value: &Value) -> String {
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
    text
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
                "docker" => CallOutcome::InvalidParams("Unknown action \"x\" for docker".into()),
                _ => CallOutcome::UnknownTool,
            }
        }
        fn list_prompts(&mut self) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "name": "debug_worker" })])
        }
        fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<Value, (i64, String)> {
            match name {
                "debug_worker" => Ok(json!({
                    "messages": [{ "role": "user", "content": { "type": "text", "text": arguments.to_string() } }]
                })),
                _ => Err((INVALID_PARAMS, "Unknown prompt".into())),
            }
        }
        fn list_resource_templates(&mut self) -> Result<Vec<Value>, String> {
            Ok(vec![json!({ "uriTemplate": "devspro://workers/{id}/log", "name": "worker-log" })])
        }
        fn read_resource(&mut self, uri: &str) -> ResourceOutcome {
            match uri {
                "devspro://workers/w1/log" => {
                    ResourceOutcome::Ok { mime_type: "text/plain".into(), value: json!("line 1") }
                }
                "devspro://llm-traces/t1" => {
                    ResourceOutcome::Ok { mime_type: "application/json".into(), value: json!({ "id": "t1" }) }
                }
                "devspro://workers/off/log" => ResourceOutcome::Failed("the workers module is switched off".into()),
                _ => ResourceOutcome::NotFound,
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

        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"docker","arguments":{"action":"x"}}}));
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);
        assert!(reply["error"]["message"].as_str().unwrap().contains("Unknown action"));

        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"workers_list","arguments":[1]}}));
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);
        assert_eq!(s.backend.calls[0], ("workers_list".to_string(), json!({})));
    }

    #[test]
    fn notifications_blank_lines_and_unknown_methods() {
        let mut s = Session::new(Fake::default());
        assert!(s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        assert!(s.handle_line("  ").is_none());
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":8,"method":"completion/complete"}));
        assert_eq!(reply["error"]["code"], METHOD_NOT_FOUND);
        let reply: Value = serde_json::from_str(&s.handle_line("{bad").unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], PARSE_ERROR);
    }

    #[test]
    fn both_eras_advertise_prompts_and_resources() {
        let mut s = Session::new(Fake::default());
        let init = send(&mut s, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        let caps = &init["result"]["capabilities"];
        assert!(caps["tools"].is_object() && caps["prompts"].is_object() && caps["resources"].is_object());
        let discover = send(&mut s, modern("server/discover", json!({})));
        let caps = &discover["result"]["capabilities"];
        assert!(caps["prompts"].is_object() && caps["resources"].is_object());
    }

    #[test]
    fn prompts_list_and_get() {
        let mut s = Session::new(Fake::default());
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":1,"method":"prompts/list"}));
        assert_eq!(reply["result"]["prompts"][0]["name"], "debug_worker");
        assert!(reply["result"].get("ttlMs").is_none());
        let reply = send(&mut s, modern("prompts/list", json!({})));
        assert_eq!(reply["result"]["resultType"], "complete");
        assert_eq!(reply["result"]["ttlMs"], 0);

        let reply = send(&mut s, modern("prompts/get", json!({ "name": "debug_worker", "arguments": { "worker": "q" } })));
        assert_eq!(reply["result"]["resultType"], "complete");
        assert!(reply["result"]["messages"][0]["content"]["text"].as_str().unwrap().contains("\"q\""));
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":2,"method":"prompts/get","params":{"name":"nope"}}));
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":3,"method":"prompts/get","params":{}}));
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn resources_list_templates_and_read() {
        let mut s = Session::new(Fake::default());
        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":1,"method":"resources/list"}));
        assert_eq!(reply["result"]["resources"], json!([]));
        let reply = send(&mut s, modern("resources/templates/list", json!({})));
        assert_eq!(reply["result"]["resourceTemplates"][0]["uriTemplate"], "devspro://workers/{id}/log");
        assert_eq!(reply["result"]["resultType"], "complete");

        let reply = send(&mut s, json!({"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"devspro://workers/w1/log"}}));
        let content = &reply["result"]["contents"][0];
        assert_eq!(content["uri"], "devspro://workers/w1/log");
        assert_eq!(content["mimeType"], "text/plain");
        assert_eq!(content["text"], "line 1");
        let reply = send(&mut s, modern("resources/read", json!({ "uri": "devspro://llm-traces/t1" })));
        assert!(reply["result"]["contents"][0]["text"].as_str().unwrap().contains("\"t1\""));
        assert_eq!(reply["result"]["resultType"], "complete");
    }

    #[test]
    fn resource_errors_follow_the_era() {
        let mut s = Session::new(Fake::default());
        let legacy = send(&mut s, json!({"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"devspro://x"}}));
        assert_eq!(legacy["error"]["code"], LEGACY_RESOURCE_NOT_FOUND);
        assert_eq!(legacy["error"]["data"]["uri"], "devspro://x");
        let reply = send(&mut s, modern("resources/read", json!({ "uri": "devspro://x" })));
        assert_eq!(reply["error"]["code"], INVALID_PARAMS);
        let refused = send(&mut s, modern("resources/read", json!({ "uri": "devspro://workers/off/log" })));
        assert_eq!(refused["error"]["code"], INTERNAL_ERROR);
        assert!(refused["error"]["message"].as_str().unwrap().contains("switched off"));
        let no_uri = send(&mut s, json!({"jsonrpc":"2.0","id":2,"method":"resources/read","params":{}}));
        assert_eq!(no_uri["error"]["code"], INVALID_PARAMS);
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
