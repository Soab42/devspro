//! Tools of the Hosts file module. Every change rewrites the system hosts file
//! through DevsPro's elevated helper, so each one shows the OS admin prompt.

use super::super::registry::{no_arguments, parse, to_value, Tier, Tool};
use crate::modules::hosts_file::{self, HostsView};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::Manager;

const MODULE: &str = "hosts";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddArgs {
    ip: Option<String>,
    hostname: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateArgs {
    line_no: usize,
    ip: String,
    hostnames: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveArgs {
    line_no: usize,
}

fn line_no() -> Value {
    json!({ "type": "integer", "minimum": 1, "description": "The entry's 1-based line number, from hosts_read. Re-read after any change: line numbers shift." })
}

fn ip() -> Value {
    json!({ "type": "string", "description": "IPv4 or IPv6 address, e.g. `127.0.0.1`." })
}

fn add_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "ip": { "type": "string", "description": "IPv4 or IPv6 address (default `127.0.0.1`)." },
            "hostname": { "type": "string", "description": "Hostname to map, e.g. `api.test`." }
        },
        "required": ["hostname"],
        "additionalProperties": false
    })
}

fn update_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "line_no": line_no(),
            "ip": ip(),
            "hostnames": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Every hostname the line should map (replaces the current ones)." }
        },
        "required": ["line_no", "ip", "hostnames"],
        "additionalProperties": false
    })
}

fn remove_schema() -> Value {
    json!({ "type": "object", "properties": { "line_no": line_no() }, "required": ["line_no"], "additionalProperties": false })
}

/// A hosts view without its raw text, which repeats the entries and would only
/// fill the agent's context.
fn view(view: HostsView) -> Result<Value, String> {
    let mut value = to_value(view)?;
    if let Some(object) = value.as_object_mut() {
        object.remove("raw");
    }
    Ok(value)
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "hosts_read",
            title: "Read the hosts file",
            description: "The system hosts file's entries: line number, IP, hostnames, comment, and whether DevsPro \
                          manages the line; plus missing_site_hostnames, the enabled DevsPro sites with no loopback \
                          entry (those sites won't open in a browser until they get one).",
            module: MODULE,
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| {
                let mut value = view(hosts_file::hosts_file_read()?)?;
                value["missing_site_hostnames"] = json!(hosts_file::hosts_file_missing_sites(app.state())?);
                Ok(value)
            },
        },
        Tool {
            name: "hosts_add",
            title: "Add a hosts entry",
            description: "Adds a line mapping a hostname to an IP (127.0.0.1 unless given) to the system hosts file, \
                          through the OS admin prompt. Refuses a hostname that is already mapped. Returns the \
                          updated entries.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: add_schema,
            handler: |app, args| {
                let a: AddArgs = parse(args)?;
                let ip = a.ip.unwrap_or_else(|| "127.0.0.1".to_string());
                hosts_file::hosts_file_add(app.clone(), ip, a.hostname).and_then(view)
            },
        },
        Tool {
            name: "hosts_update",
            title: "Change a hosts entry",
            description: "Replaces the IP and hostnames of one line in the system hosts file (its comment is kept), \
                          through the OS admin prompt. Refuses to drop localhost from a line. Returns the updated entries.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: update_schema,
            handler: |app, args| {
                let a: UpdateArgs = parse(args)?;
                hosts_file::hosts_file_update(app.clone(), a.line_no, a.ip, a.hostnames).and_then(view)
            },
        },
        Tool {
            name: "hosts_remove",
            title: "Remove a hosts entry",
            description: "Deletes one line from the system hosts file, through the OS admin prompt. Refuses a line \
                          that defines localhost. Returns the updated entries.",
            module: MODULE,
            tier: Tier::Elevated,
            input_schema: remove_schema,
            handler: |app, args| {
                let a: RemoveArgs = parse(args)?;
                hosts_file::hosts_file_remove(app.clone(), a.line_no).and_then(view)
            },
        },
    ]
}
