//! Env Diff tools. Off by default for every agent; `.env` files hold secrets,
//! so reading one is Secret tier.

use super::super::registry::{parse, Tier, Tool};
use crate::modules::env_diff;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    contents: String,
}

fn read_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "path": { "type": "string", "description": "Absolute path of the env file, e.g. a project's `.env`." } },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn write_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Absolute path of an existing env file." },
            "contents": { "type": "string", "description": "The file's complete new text, `KEY=value` lines." }
        },
        "required": ["path", "contents"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "env_diff_read_file",
            title: "Read an env file",
            description: "Returns the raw text of an env file (e.g. `.env`, `.env.example`) given by absolute \
                          path, at most 1 MB. Env files usually hold passwords and API keys.",
            module: "env-diff",
            tier: Tier::Secret,
            input_schema: read_schema,
            handler: |_app, args| {
                let a: ReadArgs = parse(args)?;
                env_diff::env_diff_read_file(a.path).map(Value::String)
            },
        },
        Tool {
            name: "env_diff_write_file",
            title: "Overwrite an env file",
            description: "Replaces the whole contents of an existing env file (absolute path) in place, \
                          keeping its permissions. It does not create files.",
            module: "env-diff",
            tier: Tier::Destructive,
            input_schema: write_schema,
            handler: |_app, args| {
                let a: WriteArgs = parse(args)?;
                env_diff::env_diff_write_file(a.path, a.contents).map(Value::String)
            },
        },
    ]
}
