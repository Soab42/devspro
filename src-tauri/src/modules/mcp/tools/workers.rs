use super::super::registry::{done, id_schema, no_arguments, parse, tail_lines, tail_schema, to_value, Tier, Tool};
use crate::modules::workers;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::Manager;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveArgs {
    id: Option<String>,
    name: String,
    command: String,
    working_dir: Option<String>,
    site_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Start,
    Stop,
    Restart,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlArgs {
    id: String,
    action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogsArgs {
    id: String,
    tail: Option<u32>,
}

fn save_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "description": "Leave out to create a worker; give an existing id to change it." },
            "name": { "type": "string", "description": "A short name shown in DevsPro." },
            "command": { "type": "string", "description": "The command to keep running, e.g. `php artisan queue:work`." },
            "working_dir": { "type": "string", "description": "Absolute directory to run it in." },
            "site_id": { "type": "string", "description": "Optionally, the DevsPro site this worker belongs to." }
        },
        "required": ["name", "command"],
        "additionalProperties": false
    })
}

fn control_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": id_schema("worker"),
            "action": { "type": "string", "enum": ["start", "stop", "restart"] }
        },
        "required": ["id", "action"],
        "additionalProperties": false
    })
}

fn id_only() -> Value {
    json!({ "type": "object", "properties": { "id": id_schema("worker") }, "required": ["id"], "additionalProperties": false })
}

fn logs_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": id_schema("worker"), "tail": tail_schema() },
        "required": ["id"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "workers_list",
            title: "List workers",
            description: "DevsPro's background workers (long-running commands such as queue workers or dev \
                          servers): id, name, command, working directory and whether each is running now.",
            module: "workers",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| workers::workers_list(app.state(), app.state()).and_then(to_value),
        },
        Tool {
            name: "workers_save",
            title: "Create or change a worker",
            description: "Creates a background worker (no id) or changes one (with id). It is saved, not \
                          started: use workers_control to start it. Runs a command of your choosing, so the \
                          user approves each call.",
            module: "workers",
            tier: Tier::Exec,
            input_schema: save_schema,
            handler: |app, args| {
                let a: SaveArgs = parse(args)?;
                match a.id {
                    None => workers::workers_create(app.state(), a.name, a.command, a.working_dir, a.site_id),
                    Some(id) => workers::workers_update(app.state(), id, a.name, a.command, a.working_dir, a.site_id),
                }
                .and_then(to_value)
            },
        },
        Tool {
            name: "workers_control",
            title: "Start, stop or restart a worker",
            description: "Starts, stops or restarts one of DevsPro's background workers and returns its new state.",
            module: "workers",
            tier: Tier::Write,
            input_schema: control_schema,
            handler: |app, args| {
                let a: ControlArgs = parse(args)?;
                match a.action {
                    Action::Start => workers::workers_start(app.clone(), app.state(), app.state(), a.id),
                    Action::Stop => workers::workers_stop(app.state(), app.state(), a.id),
                    Action::Restart => workers::workers_restart(app.clone(), app.state(), app.state(), a.id),
                }
                .and_then(to_value)
            },
        },
        Tool {
            name: "workers_logs",
            title: "Read a worker's log",
            description: "The last lines a background worker printed (stdout and stderr), oldest first.",
            module: "workers",
            tier: Tier::Read,
            input_schema: logs_schema,
            handler: |app, args| {
                let a: LogsArgs = parse(args)?;
                workers::workers_logs(app.clone(), a.id, tail_lines(a.tail)).map(Value::String)
            },
        },
        Tool {
            name: "workers_delete",
            title: "Delete a worker",
            description: "Stops a background worker if it is running and deletes it and its log.",
            module: "workers",
            tier: Tier::Destructive,
            input_schema: id_only,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                workers::workers_delete(app.clone(), app.state(), app.state(), a.id).map(|_| done("worker deleted"))
            },
        },
    ]
}
