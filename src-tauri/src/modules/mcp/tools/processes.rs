use super::super::registry::{parse, to_value, Tier, Tool};
use crate::modules::processes;
use serde::Deserialize;
use serde_json::{json, Value};

/// Default and ceiling for how many ports one call returns.
const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1000;
/// A command line is cut after this many characters, to keep the list compact.
const MAX_COMMAND_CHARS: usize = 300;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    port: Option<u16>,
    search: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KillArgs {
    pid: u32,
    #[serde(default)]
    force: bool,
}

fn list_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Only this port, e.g. to find what holds 3000." },
            "search": { "type": "string", "description": "Only entries whose process name or command line contains this (case-insensitive), e.g. `node`." },
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": "How many entries to return (default 100), lowest port first." }
        },
        "additionalProperties": false
    })
}

fn kill_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "pid": { "type": "integer", "minimum": 2, "description": "Process id, from ports_list." },
            "force": { "type": "boolean", "description": "Force it (SIGKILL / taskkill /F) instead of asking it to exit. Default false; use only if a polite kill didn't work." }
        },
        "required": ["pid"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "ports_list",
            title: "List listening ports",
            description: "Every listening TCP port on this machine with the process that owns it: port, address, \
                          pid, process name and its command line where the OS lets DevsPro read it (cut at 300 \
                          characters) — e.g. to find the forgotten dev server holding a port. Filter with port or \
                          search; `total` says how many matched before the limit. macOS returns nothing yet.",
            module: "processes",
            tier: Tier::Read,
            input_schema: list_schema,
            handler: |_app, args| {
                let a: ListArgs = parse(args)?;
                let needle = a.search.map(|s| s.to_lowercase()).filter(|s| !s.is_empty());
                let mut ports: Vec<_> = processes::processes_list_ports()?
                    .into_iter()
                    .filter(|p| a.port.is_none_or(|port| p.port == port))
                    .filter(|p| {
                        needle.as_deref().is_none_or(|n| {
                            [&p.process_name, &p.command]
                                .into_iter()
                                .flatten()
                                .any(|text| text.to_lowercase().contains(n))
                        })
                    })
                    .collect();
                ports.sort_by_key(|p| p.port);
                let total = ports.len();
                ports.truncate(a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT));
                for port in &mut ports {
                    if let Some(command) = port.command.as_mut().filter(|c| c.chars().count() > MAX_COMMAND_CHARS) {
                        *command = command.chars().take(MAX_COMMAND_CHARS).collect::<String>() + "…";
                    }
                }
                Ok(json!({ "total": total, "ports": to_value(ports)? }))
            },
        },
        Tool {
            name: "process_kill",
            title: "Kill a process",
            description: "Ends one process by pid (only that process, not its children): asks it to exit, or \
                          forces it with force=true. Only the user's own processes can be killed; no admin \
                          prompt. Check the pid with ports_list first — pids are reused.",
            module: "processes",
            tier: Tier::Destructive,
            input_schema: kill_schema,
            handler: |_app, args| {
                let a: KillArgs = parse(args)?;
                processes::processes_kill(a.pid, a.force).map(Value::String)
            },
        },
    ]
}
