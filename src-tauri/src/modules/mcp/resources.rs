//! MCP resources: read-only views an agent (or the user, through the agent's
//! resource picker) can pull into context by URI, e.g.
//! `devspro://workers/<id>/log`.
//!
//! There is no fixed list of resources — which workers or containers exist
//! changes all the time, and listing them would mean starting DevsPro — so
//! `resources/list` is empty and these are offered as URI templates, which
//! the bridge answers from here. Reading one is a call of the matching read
//! tool, made in the app under the same policy and audit as `tools/call`.

use super::policy::Scope;
use super::registry;
use serde_json::{json, Value};

pub struct Template {
    /// The URI is `{prefix}{variable}{suffix}`.
    pub prefix: &'static str,
    pub variable: &'static str,
    pub suffix: &'static str,
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub mime_type: &'static str,
    /// The read tool that serves it, and the argument the variable fills.
    pub tool: &'static str,
    pub argument: &'static str,
    /// After `resource:` in the activity log.
    pub audit: &'static str,
}

impl Template {
    pub fn uri_template(&self) -> String {
        format!("{}{{{}}}{}", self.prefix, self.variable, self.suffix)
    }

    pub fn audit_name(&self) -> String {
        format!("resource:{}", self.audit)
    }

    fn describe(&self) -> Value {
        json!({
            "uriTemplate": self.uri_template(),
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "mimeType": self.mime_type,
        })
    }

    fn visible(&self, scope: &Scope) -> bool {
        registry::find(self.tool).is_some_and(|tool| scope.tool_visible(&tool))
    }

    /// The variable's value when `uri` is one of this template's.
    fn matches(&self, uri: &str) -> Option<String> {
        let raw = uri.strip_prefix(self.prefix)?.strip_suffix(self.suffix)?;
        // One path segment, like the ids the tools take.
        if raw.is_empty() || raw.contains('/') || raw.contains('?') || raw.contains('#') {
            return None;
        }
        let value = percent_decode(raw)?;
        (!value.is_empty() && !value.chars().any(char::is_control)).then_some(value)
    }
}

pub const TEMPLATES: [Template; 5] = [
    Template {
        prefix: "devspro://workers/",
        variable: "id",
        suffix: "/log",
        name: "worker-log",
        title: "Worker log",
        description: "The last 200 lines a DevsPro background worker printed. Ids come from workers_list.",
        mime_type: "text/plain",
        tool: "workers_logs",
        argument: "id",
        audit: "workers/log",
    },
    Template {
        prefix: "devspro://scheduled/",
        variable: "id",
        suffix: "/log",
        name: "scheduled-task-log",
        title: "Scheduled task log",
        description: "The last 200 lines a DevsPro scheduled task's runs printed. Ids come from scheduled_list.",
        mime_type: "text/plain",
        tool: "scheduled_logs",
        argument: "id",
        audit: "scheduled/log",
    },
    Template {
        prefix: "devspro://docker/",
        variable: "container",
        suffix: "/log",
        name: "container-log",
        title: "Docker container log",
        description: "The last 200 lines of a Docker container's log, by id or name from docker_list_containers.",
        mime_type: "text/plain",
        tool: "docker_logs",
        argument: "id",
        audit: "docker/log",
    },
    Template {
        prefix: "devspro://site-logs/",
        variable: "source",
        suffix: "",
        name: "site-log",
        title: "Site log",
        description: "The last 200 lines of a site's nginx access or error log or Laravel log, by id from \
                      logs_list_sources.",
        mime_type: "text/plain",
        tool: "logs_tail",
        argument: "source_id",
        audit: "site-logs",
    },
    Template {
        prefix: "devspro://llm-traces/",
        variable: "id",
        suffix: "",
        name: "llm-trace",
        title: "LLM trace",
        description: "One trace from DevsPro's local LLM trace collector in full, by id from llm_traces_list.",
        mime_type: "application/json",
        tool: "llm_traces_get",
        argument: "id",
        audit: "llm-traces",
    },
];

/// The `resources/templates/list` answer for one client: the templates whose
/// tool it may call.
pub fn visible_templates(scope: &Scope) -> Vec<Value> {
    TEMPLATES.iter().filter(|t| t.visible(scope)).map(Template::describe).collect()
}

/// Which template `uri` belongs to and the tool arguments that read it. None
/// for anything else: such a resource doesn't exist.
pub fn parse(uri: &str) -> Option<(&'static Template, Value)> {
    TEMPLATES.iter().find_map(|t| {
        let value = t.matches(uri)?;
        let mut arguments = json!({});
        arguments[t.argument] = json!(value);
        Some((t, arguments))
    })
}

/// `%XX` escapes, as RFC 6570 expansion writes them. None for a broken
/// escape or bytes that aren't UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::mcp::clients::Client;
    use crate::modules::mcp::registry::Tier;
    use crate::modules::mcp::settings::McpSettings;

    fn scope(modules: Option<Vec<&str>>, tiers: Vec<Tier>, disabled: &[&str]) -> Scope {
        Scope {
            settings: McpSettings { enabled: true, ..Default::default() },
            client: Client {
                id: "c".into(),
                name: "C".into(),
                modules: modules.map(|m| m.into_iter().map(str::to_string).collect()),
                tiers,
                always_allow: Vec::new(),
                tool_mode: Default::default(),
                enforce: false,
                agent: None,
                created_at: String::new(),
                last_used_at: None,
                revoked_at: None,
            },
            disabled_modules: disabled.iter().map(|m| m.to_string()).collect(),
        }
    }

    #[test]
    fn every_template_is_served_by_a_read_tool_that_takes_its_argument() {
        for t in &TEMPLATES {
            let tool = registry::find(t.tool).unwrap_or_else(|| panic!("{} names unknown tool {}", t.name, t.tool));
            assert_eq!(tool.tier, Tier::Read, "{} must be read-only", t.name);
            let schema = (tool.input_schema)();
            assert!(schema["properties"].get(t.argument).is_some(), "{} doesn't take {}", t.tool, t.argument);
            assert!(t.prefix.starts_with("devspro://"));
        }
    }

    #[test]
    fn templates_follow_scope_tiers_and_disabled_modules() {
        let all = visible_templates(&scope(None, vec![Tier::Read], &[]));
        assert_eq!(all.len(), TEMPLATES.len());
        assert_eq!(all[0]["uriTemplate"], "devspro://workers/{id}/log");

        let workers = visible_templates(&scope(Some(vec!["workers"]), vec![Tier::Read], &[]));
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0]["name"], "worker-log");

        assert!(visible_templates(&scope(None, vec![Tier::Write], &[])).is_empty(), "needs the read tier");
        let no_docker = visible_templates(&scope(None, vec![Tier::Read], &["docker"]));
        assert!(no_docker.iter().all(|t| t["name"] != "container-log"));
    }

    #[test]
    fn uris_route_to_their_tool() {
        let (t, args) = parse("devspro://workers/w-1/log").unwrap();
        assert_eq!((t.tool, args), ("workers_logs", json!({ "id": "w-1" })));
        let (t, args) = parse("devspro://docker/my%20db/log").unwrap();
        assert_eq!((t.tool, args), ("docker_logs", json!({ "id": "my db" })));
        let (t, args) = parse("devspro://site-logs/site-1%3Aerror").unwrap();
        assert_eq!((t.tool, args), ("logs_tail", json!({ "source_id": "site-1:error" })));
        let (t, args) = parse("devspro://llm-traces/abc").unwrap();
        assert_eq!((t.tool, args, t.audit_name()), ("llm_traces_get", json!({ "id": "abc" }), "resource:llm-traces".into()));
    }

    #[test]
    fn other_uris_do_not_exist() {
        for uri in [
            "devspro://workers//log",
            "devspro://workers/a/b/log",
            "devspro://workers/a",
            "devspro://workers/a/log?x=1",
            "devspro://llm-traces/a/b",
            "devspro://workers/%2/log",
            "devspro://workers/%0A/log",
            "devspro://nope/a",
            "file:///etc/passwd",
        ] {
            assert!(parse(uri).is_none(), "{uri}");
        }
    }
}
