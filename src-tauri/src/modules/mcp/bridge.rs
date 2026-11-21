//! `devspro --mcp-stdio`: the process an agent starts for its DevsPro MCP
//! server. It speaks newline-delimited JSON-RPC on stdin/stdout and never
//! starts Tauri — no window, no tray, no database lock.
//!
//! stdout carries protocol messages only; anything else written there would
//! corrupt the stream, so diagnostics go to stderr, which agents log.
//!
//! Tested on Windows: the release binary is a GUI-subsystem program
//! (`windows_subsystem = "windows"`), and pipes an agent passes it still work
//! for all three streams, UTF-8 included, with no console window created.
//!
//! For now every request is answered with an error saying the server is not
//! ready; forwarding to the app (and starting it on demand) comes next.

use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// JSON-RPC "internal error".
const INTERNAL_ERROR: i64 = -32603;
/// JSON-RPC "parse error".
const PARSE_ERROR: i64 = -32700;

/// Runs until stdin closes — the agent ending its session. Returns the
/// process exit code.
pub fn run() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                eprintln!("devspro mcp: could not read stdin: {e}");
                return 1;
            }
        };
        if let Some(reply) = respond(&line) {
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                // The agent closed our stdout: nothing left to answer.
                return 0;
            }
        }
    }
    0
}

/// The reply to one line, or None when nothing is owed (a blank line or a
/// notification, which has no id).
fn respond(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let message: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(error(Value::Null, PARSE_ERROR, &format!("invalid JSON: {e}")).to_string()),
    };
    let id = message.get("id")?.clone();
    Some(error(id, INTERNAL_ERROR, "the DevsPro MCP server is not available in this build yet").to_string())
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_get_an_error_with_their_id() {
        let reply: Value = serde_json::from_str(&respond(r#"{"jsonrpc":"2.0","id":7,"method":"initialize"}"#).unwrap()).unwrap();
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["error"]["code"], INTERNAL_ERROR);
    }

    #[test]
    fn notifications_and_blank_lines_get_no_reply() {
        assert!(respond(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        assert!(respond("   ").is_none());
    }

    #[test]
    fn bad_json_gets_a_parse_error() {
        let reply: Value = serde_json::from_str(&respond("{nope").unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], PARSE_ERROR);
        assert!(reply["id"].is_null());
    }
}
