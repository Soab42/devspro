use super::super::registry::{parse, to_value, Tier, Tool};
use crate::modules::redis::{self, RedisConn};
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// Default and ceiling for how much of one string value (or job payload) is
/// returned; a cached page or serialized object can run to megabytes.
const DEFAULT_MAX_CHARS: usize = 10_000;
const MAX_MAX_CHARS: usize = 200_000;

/// The connection fields every tool takes. Repeated in each args struct rather
/// than flattened, because serde's `flatten` doesn't work with
/// `deny_unknown_fields`.
macro_rules! conn_args {
    ($name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct $name {
            host: Option<String>,
            port: Option<u16>,
            password: Option<String>,
            db: Option<u32>,
            $($field: $ty,)*
        }

        impl $name {
            fn conn(&self) -> RedisConn {
                RedisConn { host: self.host.clone(), port: self.port, password: self.password.clone(), db: self.db }
            }
        }
    };
}

conn_args!(ConnArgs {});
conn_args!(ScanArgs { pattern: Option<String>, cursor: Option<String>, count: Option<u32> });
conn_args!(GetArgs { key: String, max_chars: Option<usize> });
conn_args!(PeekArgs { queue: String, index: Option<i64>, max_chars: Option<usize> });
conn_args!(DeleteArgs { keys: Vec<String> });

/// The connection properties, plus a tool's own, as one object schema.
fn schema(own: Value, required: &[&str]) -> Value {
    let mut properties: Map<String, Value> = Map::new();
    properties.insert("host".into(), json!({ "type": "string", "description": "Redis host (default 127.0.0.1)." }));
    properties.insert("port".into(), json!({ "type": "integer", "minimum": 1, "maximum": 65535, "description": "Redis port (default 6379)." }));
    properties.insert("password".into(), json!({ "type": "string", "description": "AUTH password, if the server has one." }));
    properties.insert("db".into(), json!({ "type": "integer", "minimum": 0, "description": "Database number (default 0)." }));
    if let Value::Object(own) = own {
        properties.extend(own);
    }
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn max_chars_schema() -> Value {
    json!({ "type": "integer", "minimum": 100, "maximum": MAX_MAX_CHARS, "description": "Cut text values longer than this many characters (default 10000)." })
}

fn conn_schema() -> Value {
    schema(json!({}), &[])
}

fn scan_schema() -> Value {
    schema(
        json!({
            "pattern": { "type": "string", "description": "Glob to match keys, e.g. `laravel_cache:*` (default `*`). Narrow with this on a big database." },
            "cursor": { "type": "string", "description": "The cursor a previous call returned, to continue; leave out (or \"0\") to start. A returned cursor of \"0\" means the scan is complete." },
            "count": { "type": "integer", "minimum": 10, "maximum": 1000, "description": "SCAN COUNT hint: roughly how many keys to look at per call (default 100). A page can hold fewer matches, even none, while the cursor isn't \"0\" yet." }
        }),
        &[],
    )
}

fn get_schema() -> Value {
    schema(
        json!({
            "key": { "type": "string", "description": "The exact key, from redis_scan." },
            "max_chars": max_chars_schema()
        }),
        &["key"],
    )
}

fn peek_schema() -> Value {
    schema(
        json!({
            "queue": { "type": "string", "description": "The queue's full pending-list key (`key` from redis_laravel_queues), or a bare queue name for an unprefixed `queues:<name>`." },
            "index": { "type": "integer", "description": "Position in the pending list, 0 = next job to run (default 0); negative counts from the end." },
            "max_chars": max_chars_schema()
        }),
        &["queue"],
    )
}

fn delete_schema() -> Value {
    schema(
        json!({ "keys": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Exact keys to delete (no patterns)." } }),
        &["keys"],
    )
}

/// Cuts `value[field]` when it is a string longer than `max` characters, and
/// says so in `<field>_truncated` / `<field>_chars`.
fn cut_field(value: &mut Value, field: &str, max: Option<usize>) {
    let max = max.unwrap_or(DEFAULT_MAX_CHARS).clamp(100, MAX_MAX_CHARS);
    let Some(text) = value.get(field).and_then(Value::as_str) else { return };
    let Some((cut, _)) = text.char_indices().nth(max) else { return };
    let total = text.chars().count();
    let short = text[..cut].to_string();
    value[field] = Value::String(short);
    value[format!("{field}_truncated")] = Value::Bool(true);
    value[format!("{field}_chars")] = json!(total);
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "redis_ping",
            title: "Check a Redis server",
            description: "Connects to a Redis server (default 127.0.0.1:6379, db 0) and returns its version, \
                          uptime, memory use, client count and how many keys the selected db holds. Call this \
                          first to check the connection settings that every redis_ tool takes. A failure says \
                          why: nothing listening on host:port, an auth error, or another error.",
            module: "redis",
            tier: Tier::Read,
            input_schema: conn_schema,
            handler: |_app, args| {
                let a: ConnArgs = parse(args)?;
                let conn = a.conn();
                redis::redis_ping(conn.clone()).map_err(|e| redis::ping_failure(&conn, &e)).and_then(to_value)
            },
        },
        Tool {
            name: "redis_scan",
            title: "List Redis keys",
            description: "One page of keys matching a glob (SCAN, never KEYS, so it is safe on a big database), \
                          each with its type and TTL (-1 no expiry). Returns `cursor`: pass it back to get the \
                          next page; \"0\" means done. Use a specific pattern rather than paging through everything.",
            module: "redis",
            tier: Tier::Read,
            input_schema: scan_schema,
            handler: |_app, args| {
                let a: ScanArgs = parse(args)?;
                let conn = a.conn();
                redis::redis_scan(conn, a.pattern.unwrap_or_default(), a.cursor.unwrap_or_default(), a.count)
                    .and_then(to_value)
            },
        },
        Tool {
            name: "redis_get",
            title: "Read a Redis key",
            description: "A key's value by type: string, list, hash, set or zset (`none` if it doesn't exist). \
                          Collections return at most the first 100 items plus their real `length`; a string value \
                          is cut at max_chars (value_truncated / value_chars say when).",
            module: "redis",
            tier: Tier::Read,
            input_schema: get_schema,
            handler: |_app, args| {
                let a: GetArgs = parse(args)?;
                let mut value = to_value(redis::redis_get(a.conn(), a.key)?)?;
                cut_field(&mut value, "value", a.max_chars);
                Ok(value)
            },
        },
        Tool {
            name: "redis_laravel_queues",
            title: "Laravel queues in Redis",
            description: "Every Laravel queue found in the Redis db (any key prefix) with its pending, delayed \
                          and reserved job counts and its full key, plus how many Horizon keys exist.",
            module: "redis",
            tier: Tier::Read,
            input_schema: conn_schema,
            handler: |_app, args| {
                let a: ConnArgs = parse(args)?;
                redis::redis_laravel_queues(a.conn()).and_then(to_value)
            },
        },
        Tool {
            name: "redis_peek_job",
            title: "Look at a queued Laravel job",
            description: "One pending job of a Laravel Redis queue, without removing it: display name, command \
                          class, attempts, id and the raw payload (cut at max_chars). Get the queue key from \
                          redis_laravel_queues first.",
            module: "redis",
            tier: Tier::Read,
            input_schema: peek_schema,
            handler: |_app, args| {
                let a: PeekArgs = parse(args)?;
                let mut value = to_value(redis::redis_peek_job(a.conn(), a.queue, a.index)?)?;
                cut_field(&mut value, "raw", a.max_chars);
                Ok(value)
            },
        },
        Tool {
            name: "redis_delete",
            title: "Delete Redis keys",
            description: "Deletes the given keys (exact names) from the selected db and returns how many existed. \
                          Cannot be undone.",
            module: "redis",
            tier: Tier::Destructive,
            input_schema: delete_schema,
            handler: |_app, args| {
                let a: DeleteArgs = parse(args)?;
                let conn = a.conn();
                redis::redis_delete(conn, a.keys).map(|n| json!({ "deleted": n }))
            },
        },
        Tool {
            name: "redis_flush_db",
            title: "Flush a Redis database",
            description: "Deletes every key in the selected db (FLUSHDB; other databases are untouched): queued \
                          jobs, sessions and caches in it are gone for good.",
            module: "redis",
            tier: Tier::Destructive,
            input_schema: conn_schema,
            handler: |_app, args| {
                let a: ConnArgs = parse(args)?;
                redis::redis_flush_db(a.conn()).map(Value::String)
            },
        },
    ]
}
