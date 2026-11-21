use super::super::registry::{no_arguments, parse, tail_lines, tail_schema, to_value, Tier, Tool};
use crate::modules::{laravel_log, logs};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::Manager;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TailArgs {
    source_id: String,
    tail: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LaravelErrorsArgs {
    working_dir: String,
    from: String,
    to: String,
}

fn tail_args_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "source_id": { "type": "string", "description": "The log's id, from logs_list_sources (e.g. `<site id>:error`)." },
            "tail": tail_schema()
        },
        "required": ["source_id"],
        "additionalProperties": false
    })
}

fn laravel_errors_schema() -> Value {
    let stamp = "`YYYY-MM-DD HH:MM:SS` in the Laravel app's own timezone, as its log stamps entries";
    json!({
        "type": "object",
        "properties": {
            "working_dir": { "type": "string", "description": "Absolute path of the Laravel project (the folder with `artisan`), e.g. a worker's or scheduled task's working_dir." },
            "from": { "type": "string", "description": format!("Start of the window, inclusive: {stamp}.") },
            "to": { "type": "string", "description": format!("End of the window, inclusive: {stamp}.") }
        },
        "required": ["working_dir", "from", "to"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "logs_list_sources",
            title: "List site logs",
            description: "The logs DevsPro can show for its sites: each site's nginx access and error log and, \
                          for Laravel sites, storage/logs/laravel.log — with an id for logs_tail, the site's \
                          name and hostname, the kind (access / error / laravel) and the file path. Only logs \
                          that exist are listed.",
            module: "logs",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| logs::logs_list_sources(app.clone(), app.state()).and_then(to_value),
        },
        Tool {
            name: "logs_tail",
            title: "Read a site log",
            description: "The last lines of one log from logs_list_sources, oldest first. Ask for fewer lines \
                          first; a Laravel log's stack traces run long.",
            module: "logs",
            tier: Tier::Read,
            input_schema: tail_args_schema,
            handler: |app, args| {
                let a: TailArgs = parse(args)?;
                logs::logs_tail(app.clone(), app.state(), a.source_id, tail_lines(a.tail)).map(Value::String)
            },
        },
        Tool {
            name: "workers_laravel_log_errors",
            title: "Laravel errors in a time window",
            description: "Error-level entries (error, critical, alert, emergency) a Laravel project logged \
                          between `from` and `to`, with stack traces (cut after 120 lines), from \
                          storage/logs/laravel.log and the daily laravel-<date>.log files; at most the last 10. \
                          This is why a queue job or scheduled run failed when its own output only says FAIL: \
                          take the run's start and end time from its log.",
            module: "workers",
            tier: Tier::Read,
            input_schema: laravel_errors_schema,
            handler: |_app, args| {
                let a: LaravelErrorsArgs = parse(args)?;
                laravel_log::laravel_log_errors(a.working_dir, a.from, a.to).and_then(to_value)
            },
        },
    ]
}
