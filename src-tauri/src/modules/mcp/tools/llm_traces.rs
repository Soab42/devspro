use super::super::registry::{block_on, done, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::llm_traces;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::Manager;

/// Default and ceiling for how many traces one call returns, so a big store
/// doesn't flood the agent's context.
const DEFAULT_LIMIT: u32 = 20;
const MAX_LIMIT: u32 = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    search: Option<String>,
    source: Option<String>,
    project: Option<String>,
    #[serde(default)]
    errors_only: bool,
    limit: Option<u32>,
    offset: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Start,
    Stop,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlArgs {
    action: Action,
    port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsArgs {
    start_with_app: Option<bool>,
    max_traces: Option<u32>,
    docker: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdsArgs {
    ids: Vec<String>,
}

fn list_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "search": { "type": "string", "description": "Text to find in trace names, inputs and outputs." },
            "source": { "type": "string", "enum": ["langfuse", "langsmith", "otel"], "description": "Only traces sent by this SDK." },
            "project": { "type": "string", "description": "Only traces of this project." },
            "errors_only": { "type": "boolean", "description": "Only traces with an error." },
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": "How many to return (default 20)." },
            "offset": { "type": "integer", "minimum": 0, "description": "How many to skip, for paging." }
        },
        "additionalProperties": false
    })
}

fn control_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["start", "stop"] },
            "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Port to start on (default: the one in its settings, 4318 unless changed)." }
        },
        "required": ["action"],
        "additionalProperties": false
    })
}

fn options_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "start_with_app": { "type": "boolean", "description": "Start the collector whenever DevsPro starts." },
            "max_traces": { "type": "integer", "minimum": 100, "maximum": 50000, "description": "Oldest traces are deleted beyond this many." },
            "docker": { "type": "boolean", "description": "Also listen on the Docker bridges so containers can send traces." }
        },
        "additionalProperties": false
    })
}

fn id_schema() -> Value {
    json!({ "type": "object", "properties": { "id": { "type": "string", "description": "Trace id, from llm_traces_list." } }, "required": ["id"], "additionalProperties": false })
}

fn ids_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Trace ids to delete." } },
        "required": ["ids"],
        "additionalProperties": false
    })
}

fn status(app: &tauri::AppHandle) -> Result<Value, String> {
    block_on(llm_traces::llm_traces_status(app.clone(), app.state())).and_then(to_value)
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "llm_traces_status",
            title: "LLM trace collector status",
            description: "Whether DevsPro's local LLM trace collector is running, its URL (what to point an \
                          app's Langfuse / LangSmith / OpenTelemetry SDK at), port, settings and storage stats.",
            module: "llm-traces",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| status(app),
        },
        Tool {
            name: "llm_traces_control",
            title: "Start or stop the LLM trace collector",
            description: "Starts or stops DevsPro's local LLM trace collector and returns its status.",
            module: "llm-traces",
            tier: Tier::Write,
            input_schema: control_schema,
            handler: |app, args| {
                let a: ControlArgs = parse(args)?;
                match a.action {
                    Action::Start => {
                        let port = match a.port {
                            Some(port) => port,
                            None => block_on(llm_traces::llm_traces_status(app.clone(), app.state()))?.port,
                        };
                        block_on(llm_traces::llm_traces_start(app.clone(), app.state(), port))
                    }
                    Action::Stop => block_on(llm_traces::llm_traces_stop(app.clone(), app.state())),
                }
                .and_then(to_value)
            },
        },
        Tool {
            name: "llm_traces_set_options",
            title: "Change LLM trace collector settings",
            description: "Changes the collector's settings; anything left out keeps its current value.",
            module: "llm-traces",
            tier: Tier::Write,
            input_schema: options_schema,
            handler: |app, args| {
                let a: OptionsArgs = parse(args)?;
                let now = block_on(llm_traces::llm_traces_status(app.clone(), app.state()))?;
                block_on(llm_traces::llm_traces_set_options(
                    app.clone(),
                    app.state(),
                    a.start_with_app.unwrap_or(now.start_with_app),
                    a.max_traces.unwrap_or(now.max_traces),
                    a.docker.unwrap_or(now.docker),
                ))
                .and_then(to_value)
            },
        },
        Tool {
            name: "llm_traces_list",
            title: "List LLM traces",
            description: "Traces that LLM apps on this machine sent to DevsPro's local Langfuse / LangSmith / \
                          OpenTelemetry collector, newest first: id, name, source, project, timing, tokens, \
                          cost and whether it failed. Stored traces are readable while the collector is stopped.",
            module: "llm-traces",
            tier: Tier::Read,
            input_schema: list_schema,
            handler: |app, args| {
                let args: ListArgs = parse(args)?;
                let query = json!({
                    "search": args.search,
                    "source": args.source,
                    "project": args.project,
                    "errors_only": args.errors_only,
                    "limit": args.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT),
                    "offset": args.offset,
                });
                let query = serde_json::from_value(query).map_err(|e| e.to_string())?;
                llm_traces::llm_traces_list(app.clone(), query).and_then(to_value)
            },
        },
        Tool {
            name: "llm_traces_get",
            title: "Read one LLM trace",
            description: "One trace in full: every span / generation with its input, output, model, tokens, \
                          timing and errors. Large traces are cut; narrow down with llm_traces_list first.",
            module: "llm-traces",
            tier: Tier::Read,
            input_schema: id_schema,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                match llm_traces::llm_traces_get(app.clone(), a.id.clone())? {
                    Some(detail) => to_value(detail),
                    None => Err(format!("no trace {}", a.id)),
                }
            },
        },
        Tool {
            name: "llm_traces_recent_requests",
            title: "Recent collector requests",
            description: "The last requests SDKs sent to the collector, with status and any error — for \
                          finding out why an app's traces aren't arriving.",
            module: "llm-traces",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| llm_traces::llm_traces_recent(app.clone()).and_then(to_value),
        },
        Tool {
            name: "llm_traces_delete",
            title: "Delete LLM traces",
            description: "Deletes the given traces and everything recorded in them.",
            module: "llm-traces",
            tier: Tier::Destructive,
            input_schema: ids_schema,
            handler: |app, args| {
                let a: IdsArgs = parse(args)?;
                llm_traces::llm_traces_delete(app.clone(), a.ids).map(|n| json!({ "deleted": n }))
            },
        },
        Tool {
            name: "llm_traces_clear",
            title: "Delete all LLM traces",
            description: "Deletes every stored trace.",
            module: "llm-traces",
            tier: Tier::Destructive,
            input_schema: no_arguments,
            handler: |app, _args| llm_traces::llm_traces_clear(app.clone()).map(|_| done("all traces deleted")),
        },
    ]
}
