//! The MCP backend for one paired agent, shared by the stdio bridge and
//! direct HTTP so both list, name and route tools the same way (the client's
//! tool mode included). Each supplies only how to read the client's scope
//! and how to send a real tool call or resource read to the app's policy.

use super::grouped;
use super::policy::Scope;
use super::prompts;
use super::protocol::{Backend, CallOutcome, ResourceOutcome, INTERNAL_ERROR};
use super::resources;
use serde_json::Value;

/// How an agent's requests reach DevsPro.
pub trait Link {
    /// Which client this is and what it may see.
    fn scope(&mut self) -> Result<Scope, String>;
    /// A call of a real tool, through the app's policy, approval and audit.
    fn call(&mut self, tool: &str, arguments: Value) -> CallOutcome;
    /// A read of a resource some template matches, through the same.
    fn read(&mut self, uri: &str, mime_type: &str) -> ResourceOutcome;
}

pub struct AgentBackend<L: Link>(pub L);

impl<L: Link> Backend for AgentBackend<L> {
    fn instructions(&mut self) -> String {
        // The default layout when the client can't be read yet; listing
        // tools then explains what's wrong.
        grouped::instructions(self.0.scope().map(|s| s.client.tool_mode).unwrap_or_default())
    }

    fn list_tools(&mut self) -> Result<Vec<Value>, String> {
        Ok(grouped::list_tools(&self.0.scope()?))
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> CallOutcome {
        // A name that is neither a tool nor a group goes nowhere (the bridge
        // doesn't start DevsPro for it).
        if !grouped::is_tool_or_group(name) {
            return CallOutcome::UnknownTool;
        }
        let scope = self.0.scope();
        grouped::call(scope, name, arguments, |tool, arguments| self.0.call(tool, arguments))
    }

    fn list_prompts(&mut self) -> Result<Vec<Value>, String> {
        Ok(prompts::list(&self.0.scope()?))
    }

    fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<Value, (i64, String)> {
        let scope = self.0.scope().map_err(|e| (INTERNAL_ERROR, e))?;
        prompts::get(&scope, name, arguments)
    }

    fn list_resource_templates(&mut self) -> Result<Vec<Value>, String> {
        Ok(resources::visible_templates(&self.0.scope()?))
    }

    fn read_resource(&mut self, uri: &str) -> ResourceOutcome {
        // A URI no template matches is not found, without going anywhere.
        let Some((template, _)) = resources::parse(uri) else {
            return ResourceOutcome::NotFound;
        };
        self.0.read(uri, template.mime_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::mcp::clients::ToolMode;
    use crate::modules::mcp::grouped::tests::scope;
    use crate::modules::mcp::protocol::Session;
    use crate::modules::mcp::registry::Tier;
    use serde_json::json;

    /// Stands in for either transport: a fixed scope, and calls recorded.
    struct Fake {
        mode: ToolMode,
        calls: Vec<String>,
    }

    impl Link for Fake {
        fn scope(&mut self) -> Result<Scope, String> {
            Ok(scope(self.mode, Some(vec!["workers"]), Tier::DEFAULT_GRANT.to_vec()))
        }
        fn call(&mut self, tool: &str, _arguments: Value) -> CallOutcome {
            self.calls.push(tool.to_string());
            CallOutcome::Ok(json!("ran"))
        }
        fn read(&mut self, _uri: &str, _mime_type: &str) -> ResourceOutcome {
            ResourceOutcome::NotFound
        }
    }

    fn session(mode: ToolMode) -> Session<AgentBackend<Fake>> {
        Session::new(AgentBackend(Fake { mode, calls: Vec::new() }))
    }

    fn send(s: &mut Session<AgentBackend<Fake>>, message: Value) -> Value {
        serde_json::from_str(&s.handle_line(&message.to_string()).unwrap()).unwrap()
    }

    #[test]
    fn the_session_follows_the_clients_mode() {
        let mut grouped = session(ToolMode::Grouped);
        let init = send(&mut grouped, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}));
        assert!(init["result"]["instructions"].as_str().unwrap().contains("\"help\""));
        let list = send(&mut grouped, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        assert_eq!(list["result"]["tools"][0]["name"], "workers");
        let call = send(
            &mut grouped,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"workers","arguments":{"action":"list"}}}),
        );
        assert_eq!(call["result"]["isError"], false);
        let bad = send(
            &mut grouped,
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"workers","arguments":{"action":"nope"}}}),
        );
        assert_eq!(bad["error"]["code"], crate::modules::mcp::protocol::INVALID_PARAMS);
        assert!(bad["error"]["message"].as_str().unwrap().contains("Valid actions: list"));

        let mut full = session(ToolMode::Full);
        let list = send(&mut full, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"workers_list") && !names.contains(&"workers"));
        let call = send(
            &mut full,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"workers","arguments":{"action":"list"}}}),
        );
        assert_eq!(call["error"]["code"], crate::modules::mcp::protocol::INVALID_PARAMS);
    }

    #[test]
    fn grouped_calls_reach_the_link_as_the_real_tool() {
        let mut backend = AgentBackend(Fake { mode: ToolMode::Grouped, calls: Vec::new() });
        backend.call_tool("workers", json!({ "action": "logs", "arguments": { "id": "w1" } }));
        backend.call_tool("workers_list", json!({}));
        backend.call_tool("nope", json!({}));
        assert_eq!(backend.0.calls, vec!["workers_logs", "workers_list"]);
    }
}
