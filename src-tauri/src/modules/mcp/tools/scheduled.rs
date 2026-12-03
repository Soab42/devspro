use super::super::registry::{done, id_schema, no_arguments, parse, tail_lines, tail_schema, to_value, Tier, Tool};
use crate::modules::scheduled;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::Manager;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveArgs {
    id: Option<String>,
    name: String,
    schedule: String,
    command: String,
    working_dir: Option<String>,
    site_id: Option<String>,
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnabledArgs {
    id: String,
    enabled: bool,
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
            "id": { "type": "string", "description": "Leave out to create a task; give an existing id to change it." },
            "name": { "type": "string" },
            "schedule": { "type": "string", "description": "A 5-field cron expression: minute hour day-of-month month day-of-week, e.g. `*/5 * * * *` for every five minutes." },
            "command": { "type": "string", "description": "The command to run on that schedule." },
            "working_dir": { "type": "string", "description": "Absolute directory to run it in." },
            "site_id": { "type": "string", "description": "Optionally, the DevsPro site this task belongs to." },
            "enabled": { "type": "boolean", "description": "Whether it runs on its schedule (default true)." }
        },
        "required": ["name", "schedule", "command"],
        "additionalProperties": false
    })
}

fn enabled_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": id_schema("scheduled task"), "enabled": { "type": "boolean" } },
        "required": ["id", "enabled"],
        "additionalProperties": false
    })
}

fn id_only() -> Value {
    json!({ "type": "object", "properties": { "id": id_schema("scheduled task") }, "required": ["id"], "additionalProperties": false })
}

fn logs_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": id_schema("scheduled task"), "tail": tail_schema() },
        "required": ["id"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "scheduled_list",
            title: "List scheduled tasks",
            description: "DevsPro's scheduled tasks (commands run on a cron-style schedule by the OS scheduler, \
                          so they run even while DevsPro is closed): id, name, schedule and its meaning, command, \
                          enabled, next run, last run and the end of its last output.",
            module: "scheduled",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| scheduled::scheduled_list(app.clone(), app.state()).and_then(to_value),
        },
        Tool {
            name: "scheduled_save",
            title: "Create or change a scheduled task",
            description: "Creates a scheduled task (no id) or changes one (with id) and registers it with the \
                          OS scheduler. Runs a command of your choosing, so the user approves each call.",
            module: "scheduled",
            tier: Tier::Exec,
            input_schema: save_schema,
            handler: |app, args| {
                let a: SaveArgs = parse(args)?;
                scheduled::scheduled_save(
                    app.clone(),
                    app.state(),
                    a.id,
                    a.name,
                    a.schedule,
                    a.command,
                    a.working_dir,
                    a.site_id,
                    a.enabled,
                )
                .and_then(to_value)
            },
        },
        Tool {
            name: "scheduled_set_enabled",
            title: "Turn a scheduled task on or off",
            description: "Turns a scheduled task on or off without deleting it.",
            module: "scheduled",
            tier: Tier::Write,
            input_schema: enabled_schema,
            handler: |app, args| {
                let a: EnabledArgs = parse(args)?;
                scheduled::scheduled_set_enabled(app.clone(), app.state(), a.id, a.enabled).and_then(to_value)
            },
        },
        Tool {
            name: "scheduled_run_now",
            title: "Run a scheduled task now",
            description: "Runs a scheduled task once, right away, outside its schedule. It runs in the \
                          background; read its output with scheduled_logs.",
            module: "scheduled",
            tier: Tier::Write,
            input_schema: id_only,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                scheduled::scheduled_run_now(app.clone(), app.state(), a.id).map(|_| done("started"))
            },
        },
        Tool {
            name: "scheduled_logs",
            title: "Read a scheduled task's log",
            description: "The last lines a scheduled task's runs printed, oldest first.",
            module: "scheduled",
            tier: Tier::Read,
            input_schema: logs_schema,
            handler: |app, args| {
                let a: LogsArgs = parse(args)?;
                scheduled::scheduled_logs(app.clone(), a.id, tail_lines(a.tail)).map(Value::String)
            },
        },
        Tool {
            name: "scheduled_delete",
            title: "Delete a scheduled task",
            description: "Deletes a scheduled task, removes it from the OS scheduler and deletes its log.",
            module: "scheduled",
            tier: Tier::Destructive,
            input_schema: id_only,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                scheduled::scheduled_delete(app.clone(), app.state(), a.id).map(|_| done("scheduled task deleted"))
            },
        },
    ]
}
