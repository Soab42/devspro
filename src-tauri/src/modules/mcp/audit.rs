//! Every tool call an agent makes, kept in `mcp_audit` so the user can see
//! what was done on their behalf. Arguments are stored with anything that
//! looks like a credential replaced, and the table is trimmed to `KEEP` rows.

use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::Value;

const KEEP: i64 = 5000;
const MAX_ARGUMENTS_CHARS: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// The tool ran and failed.
    Error,
    /// The policy refused it.
    Denied,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Error => "error",
            Outcome::Denied => "denied",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: i64,
    pub at: String,
    pub client_id: String,
    pub tool: String,
    pub arguments: String,
    pub outcome: String,
    pub message: Option<String>,
    pub duration_ms: i64,
}

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "credential", "api_key", "apikey", "private_key"]
        .iter()
        .any(|s| key.contains(s))
}

/// A copy of `value` with credential-looking fields replaced.
pub fn redact(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if is_secret_key(k) && !v.is_null() { Value::String("***".into()) } else { redact(v) };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect()),
        other => other.clone(),
    }
}

pub fn record(
    conn: &Connection,
    client_id: &str,
    tool: &str,
    arguments: &Value,
    outcome: Outcome,
    message: Option<&str>,
    duration_ms: u128,
) {
    let mut args = redact(arguments).to_string();
    if args.chars().count() > MAX_ARGUMENTS_CHARS {
        args = args.chars().take(MAX_ARGUMENTS_CHARS).collect::<String>() + "…";
    }
    let message = message.map(|m| m.chars().take(2000).collect::<String>());
    let _ = conn.execute(
        "INSERT INTO mcp_audit (at, client_id, tool, arguments, outcome, message, duration_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            chrono::Local::now().to_rfc3339(),
            client_id,
            tool,
            args,
            outcome.as_str(),
            message,
            duration_ms.min(i64::MAX as u128) as i64
        ],
    );
    let _ = conn.execute(
        "DELETE FROM mcp_audit WHERE id <= (SELECT MAX(id) FROM mcp_audit) - ?1",
        [KEEP],
    );
}

pub fn recent(conn: &Connection, limit: u32) -> Result<Vec<Entry>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, at, client_id, tool, arguments, outcome, message, duration_ms
             FROM mcp_audit ORDER BY id DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([limit.clamp(1, 1000)], |row| {
            Ok(Entry {
                id: row.get(0)?,
                at: row.get(1)?,
                client_id: row.get(2)?,
                tool: row.get(3)?,
                arguments: row.get(4)?,
                outcome: row.get(5)?,
                message: row.get(6)?,
                duration_ms: row.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credentials_are_redacted_at_any_depth() {
        let args = json!({
            "name": "db",
            "new_password": "hunter2",
            "nested": [{ "apiKey": "k", "port": 5432 }],
            "token": null
        });
        let out = redact(&args);
        assert_eq!(out["name"], "db");
        assert_eq!(out["new_password"], "***");
        assert_eq!(out["nested"][0]["apiKey"], "***");
        assert_eq!(out["nested"][0]["port"], 5432);
        assert!(out["token"].is_null());
    }

    #[test]
    fn records_and_reads_back_newest_first() {
        let conn = super::super::clients::test_db();
        record(&conn, "codex", "workers_list", &json!({}), Outcome::Ok, None, 12);
        record(&conn, "codex", "redis_flush_db", &json!({"password": "x"}), Outcome::Denied, Some("no"), 1);
        let entries = recent(&conn, 10).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].tool, "redis_flush_db");
        assert_eq!(entries[0].outcome, "denied");
        assert!(!entries[0].arguments.contains('x'));
    }
}
