use super::super::registry::{parse, to_value, Tier, Tool};
use crate::modules::llm_traces;
use serde::Deserialize;
use serde_json::{json, Value};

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

pub fn tools() -> Vec<Tool> {
    vec![Tool {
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
    }]
}
