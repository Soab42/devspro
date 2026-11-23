//! The tool catalog. Each tool names the frontend module it belongs to (so a
//! module the user switched off takes its tools with it), a risk tier, its
//! argument schema, and a handler that calls the same Rust function the UI's
//! `invoke()` reaches. The bridge uses the same catalog, minus the handlers, to
//! answer `tools/list` without starting the app.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::AppHandle;

/// How much a tool can do, which decides what it needs before it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Only reads.
    Read,
    /// Changes something in a way that is easy to undo (start, stop, a setting).
    Write,
    /// Deletes, flushes, kills, restores, cleans. Needs the user's approval.
    Destructive,
    /// Runs a command, SQL or a file of the agent's own. Needs approval.
    Exec,
    /// Goes through the OS administrator prompt. Needs approval too.
    Elevated,
    /// Returns a password or other credential. Off unless the user allows it.
    Secret,
}

impl Tier {
    /// What a newly paired client gets: everything but secrets.
    pub const DEFAULT_GRANT: [Tier; 5] = [Tier::Read, Tier::Write, Tier::Destructive, Tier::Exec, Tier::Elevated];

    /// Whether the user must approve each call (or have said "always allow").
    pub fn needs_approval(self) -> bool {
        matches!(self, Tier::Destructive | Tier::Exec | Tier::Elevated)
    }

    /// MCP tool annotations. They are hints an agent may show or act on, never
    /// what the policy relies on.
    fn annotations(self) -> Value {
        match self {
            Tier::Read | Tier::Secret => json!({ "readOnlyHint": true, "openWorldHint": false }),
            Tier::Write => json!({ "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false }),
            Tier::Destructive | Tier::Elevated => {
                json!({ "readOnlyHint": false, "destructiveHint": true, "openWorldHint": false })
            }
            Tier::Exec => json!({ "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true }),
        }
    }
}

pub type Handler = fn(&AppHandle, Value) -> Result<Value, String>;

pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// The module's id in `src/app/ModuleRegistry.ts`.
    pub module: &'static str,
    pub tier: Tier,
    /// JSON Schema of the arguments, an object at the root.
    pub input_schema: fn() -> Value,
    pub handler: Handler,
}

impl Tool {
    /// The `Tool` object of `tools/list`.
    pub fn describe(&self) -> Value {
        let mut annotations = self.tier.annotations();
        annotations["title"] = json!(self.title);
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": (self.input_schema)(),
            "annotations": annotations,
        })
    }
}

/// Every tool, in a stable order.
pub fn tools() -> Vec<Tool> {
    let mut all = Vec::new();
    all.extend(super::tools::meta::tools());
    all.extend(super::tools::system::tools());
    all.extend(super::tools::docker::tools());
    all.extend(super::tools::workers::tools());
    all.extend(super::tools::scheduled::tools());
    all.extend(super::tools::llm_traces::tools());
    all.extend(super::tools::web_server::tools());
    all.extend(super::tools::hosts::tools());
    all.extend(super::tools::databases::tools());
    all.extend(super::tools::data_browser::tools());
    all.extend(super::tools::mailcatcher::tools());
    all.extend(super::tools::redis::tools());
    all.extend(super::tools::processes::tools());
    all.extend(super::tools::memory::tools());
    all.extend(super::tools::logs::tools());
    all.extend(super::tools::cleaner::tools());
    all.extend(super::tools::apps::tools());
    all.extend(super::tools::http_client::tools());
    all.extend(super::tools::misc::tools());
    all.extend(super::tools::ssh::tools());
    all.extend(super::tools::sftp::tools());
    all.extend(super::tools::file_manager::tools());
    all.extend(super::tools::env_diff::tools());
    all
}

/// The `tools/list` answer for one client.
pub fn visible_tools(scope: &super::policy::Scope) -> Vec<Value> {
    tools().iter().filter(|tool| scope.tool_visible(tool)).map(Tool::describe).collect()
}

pub fn find(name: &str) -> Option<Tool> {
    tools().into_iter().find(|t| t.name == name)
}

/// The schema of a tool that takes no arguments.
pub fn no_arguments() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

/// Arguments into a typed struct. A mismatch is the agent's mistake, reported
/// back to it as a tool error it can correct.
pub fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    let args = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))
}

pub fn to_value<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

/// Runs an `async` command from a handler. Handlers run on a blocking thread
/// (see `server.rs`), where waiting on the runtime is allowed.
pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tauri::async_runtime::block_on(future)
}

/// A short confirmation for commands that return nothing.
pub fn done(message: &str) -> Value {
    json!({ "ok": true, "message": message })
}

/// `tail` for log tools: a sensible default, and a ceiling so one call can't
/// pull a whole log into the agent's context.
pub fn tail_lines(requested: Option<u32>) -> u32 {
    requested.unwrap_or(200).clamp(1, 2000)
}

/// Schema of a `tail` argument.
pub fn tail_schema() -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": 2000, "description": "How many of the last lines to return (default 200)." })
}

/// Schema of a required string `id`.
pub fn id_schema(what: &str) -> Value {
    json!({ "type": "string", "description": format!("The {what}'s id, from the matching list tool.") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Module ids as ModuleRegistry.ts declares them.
    fn frontend_module_ids() -> HashSet<String> {
        let source = include_str!("../../../../src/app/ModuleRegistry.ts");
        source
            .lines()
            .filter_map(|l| l.trim().strip_prefix("id: \""))
            .filter_map(|rest| rest.split('"').next())
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn names_are_unique_and_valid() {
        let mut seen = HashSet::new();
        for tool in tools() {
            assert!(seen.insert(tool.name), "duplicate tool name {}", tool.name);
            assert!(
                !tool.name.is_empty()
                    && tool.name.len() <= 64
                    && tool.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "tool name {} must be lower_snake_case",
                tool.name
            );
        }
    }

    #[test]
    fn every_tool_belongs_to_a_real_module() {
        let modules = frontend_module_ids();
        assert!(modules.contains("docker"), "could not read ModuleRegistry.ts");
        for tool in tools() {
            assert!(modules.contains(tool.module), "{} names unknown module {}", tool.name, tool.module);
        }
        for optional in super::super::clients::OPTIONAL_MODULES {
            assert!(modules.contains(optional), "optional module {optional} doesn't exist");
        }
    }

    #[test]
    fn schemas_are_objects_and_descriptions_are_written() {
        for tool in tools() {
            let schema = (tool.input_schema)();
            assert_eq!(schema["type"], "object", "{}", tool.name);
            assert!(tool.description.len() > 20, "{} needs a real description", tool.name);
            let described = tool.describe();
            assert_eq!(described["name"], tool.name);
            assert!(described["annotations"]["readOnlyHint"].is_boolean());
        }
    }
}
