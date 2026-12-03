//! Grouped tools: by default an agent sees about 16 tools, one per area of
//! DevsPro (`docker`, `workers`, `web_server`…), each taking an `action` and
//! its `arguments`, instead of every tool on its own (some 170 definitions,
//! ~32 000 tokens of the agent's context). A client paired with
//! `ToolMode::Full` sees every tool separately, as before.
//!
//! Grouping only changes how tools are listed and named. A call
//! `docker(action: "list_containers", arguments: {…})` is translated here to
//! `docker_list_containers` with those arguments and then takes exactly the
//! path a direct call takes (bridge → app → policy → approval → handler →
//! audit), so the policy, tiers, approvals and the activity log still work
//! per underlying tool and show its real name.
//!
//! The bridge and direct HTTP both list and call through `list_tools` and
//! `call`, so the two can't drift apart.

use super::clients::ToolMode;
use super::policy::Scope;
use super::protocol::CallOutcome;
use super::registry::{self, Tier, Tool};
use serde_json::{json, Map, Value};

/// One grouped tool.
pub struct Group {
    pub name: &'static str,
    pub title: &'static str,
    /// One line on the area, the start of the tool's description.
    pub summary: &'static str,
    /// The frontend module ids whose tools it holds.
    pub modules: &'static [&'static str],
    /// Tool-name prefixes dropped from action names (`docker_` turns
    /// `docker_logs` into `logs`), as long as the result stays unique.
    pub strip: &'static [&'static str],
}

/// Tools that stay on their own in grouped mode.
pub const STANDALONE: [&str; 1] = ["devspro_modules"];

/// The action that describes a group's actions instead of running one.
pub const HELP: &str = "help";

pub const GROUPS: &[Group] = &[
    Group {
        name: "web_server",
        title: "Web server & local sites",
        summary: "DevsPro's web server (nginx/Apache), local HTTPS sites (*.test), the local CA and whether it \
                  is trusted, PHP versions, ports, tunnels, project scaffolding, and the hosts file (read, add, \
                  remove entries).",
        modules: &["nginx-ssl", "hosts"],
        strip: &["webserver_"],
    },
    Group {
        name: "docker",
        title: "Docker",
        summary: "Docker engine, containers, their logs and ports, and compose projects.",
        modules: &["docker"],
        strip: &["docker_"],
    },
    Group {
        name: "databases",
        title: "Databases",
        summary: "Local database servers (databases, users, backups) and the data browser (saved connections, \
                  tables, queries, edits, exports, dumps).",
        modules: &["databases", "data-browser"],
        strip: &["db_"],
    },
    Group {
        name: "workers",
        title: "Background workers",
        summary: "Background workers (queue workers, dev servers): list, start/stop, logs, Laravel errors.",
        modules: &["workers"],
        strip: &["workers_"],
    },
    Group {
        name: "scheduled",
        title: "Scheduled tasks",
        summary: "Scheduled tasks: list, save, enable, run now, logs.",
        modules: &["scheduled"],
        strip: &["scheduled_"],
    },
    Group {
        name: "llm_traces",
        title: "LLM traces",
        summary: "The local LLM trace collector: status, options, traces and their spans.",
        modules: &["llm-traces"],
        strip: &["llm_traces_"],
    },
    Group {
        name: "mail",
        title: "Mail Catcher",
        summary: "The Mail Catcher (local SMTP): status, install, and the mails it caught.",
        modules: &["mailcatcher"],
        strip: &["mailcatcher_"],
    },
    Group {
        name: "redis",
        title: "Redis",
        summary: "Redis: keys, values, Laravel queues and jobs.",
        modules: &["redis"],
        strip: &["redis_"],
    },
    Group {
        name: "system",
        title: "System",
        summary: "This machine: system info (OS, CPU, memory, disks), listening ports and what is on port N \
                  (process, pid, command line), processes and the most memory-hungry ones, services, log files.",
        modules: &["dashboard", "processes", "memory", "logs"],
        strip: &["system_"],
    },
    Group {
        name: "cleaner",
        title: "Cleaner",
        summary: "Disk usage and cleanup: biggest folders (folder sizes) and large files, cache scans, cleaning, \
                  history and settings.",
        modules: &["cleaner"],
        strip: &["cleaner_"],
    },
    Group {
        name: "apps",
        title: "Apps & DevsPro",
        summary: "Developer apps and runtimes: what is installed and its version, installs, Node versions via \
                  nvm (.nvmrc), AI agents, DevsPro updates, remote desktops.",
        modules: &["apps", "ai", "settings", "remote-desktop"],
        strip: &["apps_"],
    },
    Group {
        name: "ssh",
        title: "SSH",
        summary: "Saved SSH hosts, SSH keys in ~/.ssh (list, generate, permissions, install on a host) and \
                  ~/.ssh/config.",
        modules: &["ssh"],
        strip: &["ssh_"],
    },
    Group {
        name: "sftp",
        title: "SFTP",
        summary: "SFTP sessions to saved hosts: browse, read, write, upload, download.",
        modules: &["sftp"],
        strip: &["sftp_"],
    },
    Group {
        name: "files",
        title: "Files",
        summary: "Local files (File Manager) and .env files (Env Diff).",
        modules: &["file-manager", "env-diff"],
        strip: &["fm_"],
    },
    Group {
        name: "http",
        title: "HTTP client",
        summary: "Send HTTP requests, like curl: GET a URL or call an API (local sites too) and read the \
                  status, headers and body.",
        modules: &["http"],
        strip: &["http_"],
    },
];

/// The group a tool belongs to; None for a standalone tool or a module no
/// group holds (which a test rules out).
pub fn group_of(tool: &Tool) -> Option<&'static Group> {
    if STANDALONE.contains(&tool.name) {
        return None;
    }
    GROUPS.iter().find(|g| g.modules.contains(&tool.module))
}

/// Whether `name` is a real tool or a group, in either mode.
pub fn is_tool_or_group(name: &str) -> bool {
    find_group(name).is_some() || registry::find(name).is_some()
}

fn find_group(name: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|g| g.name == name)
}

/// One action of a group: its name and the tool it runs.
pub struct Action {
    pub name: String,
    pub tool: Tool,
}

impl Group {
    /// Every action, in catalog order, whoever the client is. Names don't
    /// depend on the client, so an action keeps its name when the user
    /// widens or narrows a scope.
    pub fn actions(&self) -> Vec<Action> {
        let tools: Vec<Tool> = registry::tools().into_iter().filter(|t| group_of(t).is_some_and(|g| g.name == self.name)).collect();
        let full: Vec<&str> = tools.iter().map(|t| t.name).collect();
        let short: Vec<Option<String>> = tools
            .iter()
            .map(|t| {
                self.strip
                    .iter()
                    .find_map(|p| t.name.strip_prefix(p))
                    .filter(|rest| rest.starts_with(|c: char| c.is_ascii_lowercase()))
                    .map(str::to_string)
            })
            .collect();
        tools
            .into_iter()
            .enumerate()
            .map(|(i, tool)| {
                // The short name only when nothing else in the group is (or
                // shortens to) the same name, and it isn't `help`.
                let name = match &short[i] {
                    Some(s)
                        if s != HELP
                            && !full.iter().enumerate().any(|(j, f)| j != i && f == s)
                            && !short.iter().enumerate().any(|(j, o)| j != i && o.as_deref() == Some(s.as_str())) =>
                    {
                        s.clone()
                    }
                    _ => tool.name.to_string(),
                };
                Action { name, tool }
            })
            .collect()
    }

    /// The actions this client may use.
    fn visible_actions(&self, scope: &Scope) -> Vec<Action> {
        self.actions().into_iter().filter(|a| scope.tool_visible(&a.tool)).collect()
    }

    /// The `Tool` object of `tools/list`, from the client's visible actions.
    fn describe(&self, actions: &[Action]) -> Value {
        let mut names: Vec<&str> = actions.iter().map(|a| a.name.as_str()).collect();
        let listed: Vec<String> = actions.iter().map(|a| format!("{} — {}", a.name, a.tool.title)).collect();
        let description = format!(
            "{} Actions: {}. Pass the action's own arguments in `arguments`; action \"help\" returns their schemas.",
            self.summary,
            listed.join("; ")
        );
        names.push(HELP);
        let read_only = actions.iter().all(|a| matches!(a.tool.tier, Tier::Read | Tier::Secret));
        let destructive = actions.iter().any(|a| a.tool.tier.needs_approval());
        let open_world = actions.iter().any(|a| a.tool.tier == Tier::Exec);
        json!({
            "name": self.name,
            "title": self.title,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": names, "description": "What to do." },
                    "arguments": {
                        "type": "object",
                        "description": "The action's arguments. Call action \"help\" (optionally with arguments \
                                        {\"actions\": [\"<action>\", …]}) to get each action's description and \
                                        argument schema.",
                    },
                },
                "required": ["action"],
                "additionalProperties": false,
            },
            "annotations": {
                "title": self.title,
                "readOnlyHint": read_only,
                "destructiveHint": destructive,
                "openWorldHint": open_world,
            },
        })
    }
}

/// The `tools/list` answer for one client, in its tool mode.
pub fn list_tools(scope: &Scope) -> Vec<Value> {
    if scope.client.tool_mode == ToolMode::Full {
        return registry::visible_tools(scope);
    }
    let mut listed: Vec<Value> = registry::tools()
        .iter()
        .filter(|t| STANDALONE.contains(&t.name) && scope.tool_visible(t))
        .map(Tool::describe)
        .collect();
    for group in GROUPS {
        let actions = group.visible_actions(scope);
        if !actions.is_empty() {
            listed.push(group.describe(&actions));
        }
    }
    listed
}

/// Appended to the server's instructions in grouped mode.
pub const INSTRUCTIONS_NOTE: &str = "Where to look: ports, processes, memory, system info → system; hosts \
file → web_server; HTTP requests → http; Node/nvm and installed tools → apps; SSH keys → ssh; folder sizes \
and cleanup → cleaner. Tools are grouped by area: call a tool such as `docker` with \
`{\"action\": \"list_containers\", \"arguments\": {…}}`. Each tool's `action` enum lists what you may do; \
`{\"action\": \"help\"}` returns every action's description and argument schema (pass \
`\"arguments\": {\"actions\": [\"…\"]}` for just some). A tool description that names another tool by its full \
name (e.g. `docker_logs`) means that group's action; calling the full name directly works too.";

/// The server's instructions for a client in this mode.
pub fn instructions(mode: ToolMode) -> String {
    match mode {
        ToolMode::Full => super::protocol::INSTRUCTIONS.to_string(),
        ToolMode::Grouped => format!("{} {INSTRUCTIONS_NOTE}", super::protocol::INSTRUCTIONS),
    }
}

/// How a prompt or text should name a tool for a client in this mode:
/// `workers_logs`, or "`workers` action `logs`".
pub fn reference(mode: ToolMode, tool_name: &str) -> String {
    if mode == ToolMode::Full {
        return tool_name.to_string();
    }
    let Some(tool) = registry::find(tool_name) else { return tool_name.to_string() };
    let Some(group) = group_of(&tool) else { return tool_name.to_string() };
    let action = group.actions().into_iter().find(|a| a.tool.name == tool_name).map(|a| a.name);
    match action {
        Some(action) => format!("`{}` action `{action}`", group.name),
        None => tool_name.to_string(),
    }
}

/// Runs a `tools/call` for a client. `scope` is the client's (an error when
/// it couldn't be read); `forward` sends a real tool's call on its way
/// through the policy, and is the only way anything runs.
pub fn call(
    scope: Result<Scope, String>,
    name: &str,
    arguments: Value,
    forward: impl FnOnce(&str, Value) -> CallOutcome,
) -> CallOutcome {
    if let Some(tool) = registry::find(name) {
        return match &scope {
            // In grouped mode a real name still works, if the client may use
            // it; a hidden one is unknown, as it is to `help`.
            Ok(scope) if scope.client.tool_mode == ToolMode::Grouped => {
                if scope.tool_visible(&tool) {
                    with_schema_on_invalid(forward(name, arguments), &tool)
                } else {
                    CallOutcome::UnknownTool
                }
            }
            // Full mode, or a scope we couldn't read: the app decides and
            // says why it refuses.
            _ => forward(name, arguments),
        };
    }
    let Some(group) = find_group(name) else {
        return CallOutcome::UnknownTool;
    };
    let scope = match scope {
        Ok(scope) => scope,
        Err(message) => return CallOutcome::Failed(message),
    };
    if scope.client.tool_mode == ToolMode::Full {
        return CallOutcome::UnknownTool;
    }
    let actions = group.visible_actions(&scope);
    if actions.is_empty() {
        return CallOutcome::UnknownTool;
    }
    let (action, inner) = match split(group, &actions, arguments) {
        Ok(parts) => parts,
        Err(message) => return CallOutcome::InvalidParams(message),
    };
    if action == HELP {
        return help(group, &actions, inner);
    }
    let Some(found) = actions.iter().find(|a| a.name == action) else {
        return CallOutcome::InvalidParams(unknown_action(group, &action, &actions));
    };
    with_schema_on_invalid(forward(found.tool.name, inner), &found.tool)
}

fn valid_actions(actions: &[Action]) -> String {
    let mut names: Vec<&str> = actions.iter().map(|a| a.name.as_str()).collect();
    names.push(HELP);
    names.join(", ")
}

fn unknown_action(group: &Group, action: &str, actions: &[Action]) -> String {
    format!("Unknown action \"{action}\" for {}. Valid actions: {}", group.name, valid_actions(actions))
}

/// `{action, arguments}` into the action and the tool's own arguments. An
/// agent that puts the arguments next to `action` instead of inside
/// `arguments` is understood.
fn split(group: &Group, actions: &[Action], arguments: Value) -> Result<(String, Value), String> {
    let Value::Object(mut map) = arguments else {
        return Err(format!("{} needs {{\"action\": …, \"arguments\": {{…}}}}", group.name));
    };
    let action = match map.remove("action") {
        Some(Value::String(action)) => action,
        _ => {
            return Err(format!(
                "{} needs an \"action\". Valid actions: {}",
                group.name,
                valid_actions(actions)
            ))
        }
    };
    let inner = match map.remove("arguments") {
        None | Some(Value::Null) => Value::Object(std::mem::take(&mut map)),
        Some(Value::Object(inner)) if map.is_empty() => Value::Object(inner),
        Some(Value::Object(_)) => {
            let extra: Vec<&String> = map.keys().collect();
            return Err(format!(
                "put every argument of the action inside \"arguments\" (found {} next to it)",
                extra.iter().map(|k| format!("\"{k}\"")).collect::<Vec<_>>().join(", ")
            ));
        }
        Some(_) => return Err("\"arguments\" must be an object".to_string()),
    };
    Ok((action, inner))
}

/// The `help` action: the requested (or every visible) action's tool,
/// description, tier and argument schema. Answered without running anything.
fn help(group: &Group, actions: &[Action], arguments: Value) -> CallOutcome {
    let wanted: Option<Vec<String>> = match arguments.get("actions") {
        None | Some(Value::Null) => None,
        Some(Value::Array(list)) => {
            let mut names = Vec::new();
            for item in list {
                match item.as_str() {
                    Some(name) => names.push(name.to_string()),
                    None => return CallOutcome::InvalidParams("\"actions\" must be a list of action names".into()),
                }
            }
            Some(names)
        }
        Some(Value::String(one)) => Some(vec![one.clone()]),
        Some(_) => return CallOutcome::InvalidParams("\"actions\" must be a list of action names".into()),
    };
    if let Some(unknown) = wanted.iter().flatten().find(|w| !actions.iter().any(|a| &a.name == *w)) {
        return CallOutcome::InvalidParams(unknown_action(group, unknown, actions));
    }
    let described: Vec<Value> = actions
        .iter()
        .filter(|a| wanted.as_ref().is_none_or(|w| w.contains(&a.name)))
        .map(|a| {
            json!({
                "action": a.name,
                "tool": a.tool.name,
                "title": a.tool.title,
                "description": a.tool.description,
                "tier": a.tool.tier,
                "inputSchema": (a.tool.input_schema)(),
            })
        })
        .collect();
    let mut result = Map::new();
    result.insert("group".into(), json!(group.name));
    result.insert(
        "usage".into(),
        json!(format!("Call {} with {{\"action\": \"<action>\", \"arguments\": {{…}}}}.", group.name)),
    );
    result.insert("actions".into(), Value::Array(described));
    CallOutcome::Ok(Value::Object(result))
}

/// A refusal for malformed arguments (`registry::parse`) gets the schema
/// they should follow, so the agent can fix them in one retry.
fn with_schema_on_invalid(outcome: CallOutcome, tool: &Tool) -> CallOutcome {
    match outcome {
        CallOutcome::Failed(message) if message.starts_with("invalid arguments") => CallOutcome::Failed(format!(
            "{message}\nExpected arguments (JSON Schema): {}",
            (tool.input_schema)()
        )),
        other => other,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::modules::mcp::clients::Client;
    use crate::modules::mcp::settings::McpSettings;
    use std::collections::HashSet;

    pub(crate) fn scope(mode: ToolMode, modules: Option<Vec<&str>>, tiers: Vec<Tier>) -> Scope {
        Scope {
            settings: McpSettings { enabled: true, ..Default::default() },
            client: Client {
                id: "c".into(),
                name: "C".into(),
                modules: modules.map(|m| m.into_iter().map(str::to_string).collect()),
                tiers,
                always_allow: Vec::new(),
                tool_mode: mode,
                enforce: false,
                agent: None,
                created_at: String::new(),
                last_used_at: None,
                revoked_at: None,
            },
            disabled_modules: Vec::new(),
        }
    }

    fn grouped() -> Scope {
        scope(ToolMode::Grouped, None, Tier::DEFAULT_GRANT.to_vec())
    }

    fn names(list: &[Value]) -> Vec<&str> {
        list.iter().map(|t| t["name"].as_str().unwrap()).collect()
    }

    fn action_names(group: &str) -> Vec<String> {
        find_group(group).unwrap().actions().into_iter().map(|a| a.name).collect()
    }

    /// The tool a call reached, and with which arguments.
    fn routed(scope: Scope, name: &str, arguments: Value) -> (CallOutcome, Option<(String, Value)>) {
        let mut seen = None;
        let outcome = call(Ok(scope), name, arguments, |tool, args| {
            seen = Some((tool.to_string(), args));
            CallOutcome::Ok(json!("ran"))
        });
        (outcome, seen)
    }

    #[test]
    fn every_tool_is_in_exactly_one_group_or_standalone() {
        for tool in registry::tools() {
            let standalone = STANDALONE.contains(&tool.name);
            let groups = GROUPS.iter().filter(|g| g.modules.contains(&tool.module)).count();
            assert!(standalone || groups == 1, "{} (module {}) is in {groups} groups", tool.name, tool.module);
        }
        for name in STANDALONE {
            assert!(registry::find(name).is_some(), "standalone {name} isn't a tool");
        }
        let mut seen = HashSet::new();
        for group in GROUPS {
            assert!(seen.insert(group.name), "duplicate group {}", group.name);
            assert!(registry::find(group.name).is_none(), "group {} shadows a tool", group.name);
            assert!(!group.actions().is_empty(), "group {} has no tools", group.name);
        }
    }

    #[test]
    fn action_names_are_unique_valid_and_never_help() {
        for group in GROUPS {
            let mut seen = HashSet::new();
            for action in group.actions() {
                assert!(seen.insert(action.name.clone()), "{} has two {} actions", group.name, action.name);
                assert_ne!(action.name, HELP);
                assert!(action.name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
            }
        }
    }

    #[test]
    fn action_names_drop_the_group_prefix_only_when_clear() {
        let docker = action_names("docker");
        assert!(docker.contains(&"list_containers".to_string()));
        assert!(docker.contains(&"logs".to_string()));
        let workers = action_names("workers");
        assert!(workers.contains(&"logs".to_string()));
        assert!(workers.contains(&"laravel_log_errors".to_string()));
        let files = action_names("files");
        assert!(files.contains(&"read_file".to_string()));
        assert!(files.contains(&"env_diff_read_file".to_string()));
        let web = action_names("web_server");
        assert!(web.contains(&"nginx_control".to_string()));
        assert!(web.contains(&"site_add".to_string()));
        assert!(web.contains(&"hosts_read".to_string()));
        let system = action_names("system");
        assert!(system.contains(&"info".to_string()));
        assert!(system.contains(&"memory_snapshot".to_string()));
        assert!(!system.contains(&"devspro_modules".to_string()));
    }

    #[test]
    fn a_clash_keeps_the_full_names() {
        // Stripping env_diff_ too would make two `read_file` actions: both
        // keep their full names, the rest still shorten.
        let files = find_group("files").unwrap();
        let clash = Group { strip: &["fm_", "env_diff_"], ..*files };
        let names: Vec<String> = clash.actions().into_iter().map(|a| a.name).collect();
        assert!(names.contains(&"fm_read_file".to_string()));
        assert!(names.contains(&"env_diff_read_file".to_string()));
        assert!(names.contains(&"list".to_string()));
    }

    #[test]
    fn grouped_listing_is_small_and_complete() {
        let full = registry::visible_tools(&scope(ToolMode::Full, None, Tier::DEFAULT_GRANT.to_vec()));
        let listed = list_tools(&grouped());
        assert!(listed.len() <= GROUPS.len() + STANDALONE.len());
        assert!(names(&listed).contains(&"devspro_modules"));
        // Optional modules aren't in "every module": no files group.
        assert!(!names(&listed).contains(&"files"));
        // Every visible tool is reachable as exactly one action.
        let mut reachable = 0;
        for tool in &listed {
            if let Some(actions) = tool["inputSchema"]["properties"]["action"]["enum"].as_array() {
                reachable += actions.len() - 1;
                assert_eq!(actions.last().unwrap(), HELP);
            } else {
                reachable += 1;
            }
        }
        assert_eq!(reachable, full.len());
        let full_size = serde_json::to_string(&full).unwrap().len();
        let grouped_size = serde_json::to_string(&listed).unwrap().len();
        println!("tools/list: full {} tools, {full_size} bytes; grouped {} tools, {grouped_size} bytes", full.len(), listed.len());
        assert!(grouped_size * 3 < full_size, "grouped {grouped_size} vs full {full_size}");
    }

    #[test]
    fn full_mode_lists_every_tool() {
        let s = scope(ToolMode::Full, None, Tier::DEFAULT_GRANT.to_vec());
        assert_eq!(list_tools(&s), registry::visible_tools(&s));
        assert!(names(&list_tools(&s)).contains(&"docker_list_containers"));
    }

    #[test]
    fn schema_enum_and_annotations_follow_the_visible_actions() {
        let read_only = scope(ToolMode::Grouped, Some(vec!["docker", "workers"]), vec![Tier::Read]);
        let listed = list_tools(&read_only);
        assert_eq!(names(&listed), vec!["docker", "workers"]);
        let docker = &listed[0];
        let schema = &docker["inputSchema"];
        assert_eq!(schema["required"], json!(["action"]));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["arguments"]["type"], "object");
        let actions: Vec<&str> = schema["properties"]["action"]["enum"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert!(actions.contains(&"list_containers"));
        assert!(!actions.contains(&"compose_down"), "a destructive action shown to a read-only client");
        assert_eq!(docker["annotations"]["readOnlyHint"], true);
        assert_eq!(docker["annotations"]["destructiveHint"], false);
        assert_eq!(docker["annotations"]["openWorldHint"], false);
        let description = docker["description"].as_str().unwrap();
        assert!(description.contains("list_containers — "));
        assert!(!description.contains("compose_down"));

        let everything = list_tools(&grouped());
        let docker = everything.iter().find(|t| t["name"] == "docker").unwrap();
        assert_eq!(docker["annotations"]["readOnlyHint"], false);
        assert_eq!(docker["annotations"]["destructiveHint"], true);
        let databases = everything.iter().find(|t| t["name"] == "databases").unwrap();
        assert_eq!(databases["annotations"]["openWorldHint"], true, "db_query runs SQL");
    }

    #[test]
    fn groups_without_a_visible_action_are_left_out() {
        let mut s = scope(ToolMode::Grouped, Some(vec!["docker", "redis"]), Tier::DEFAULT_GRANT.to_vec());
        s.disabled_modules = vec!["redis".into()];
        assert_eq!(names(&list_tools(&s)), vec!["docker"]);
        // Secrets only: databases has db_credentials, but secrets are off.
        let secrets = scope(ToolMode::Grouped, Some(vec!["databases"]), vec![Tier::Secret]);
        assert!(list_tools(&secrets).is_empty());
    }

    #[test]
    fn calls_are_translated_to_the_real_tool() {
        let (outcome, seen) = routed(grouped(), "docker", json!({ "action": "logs", "arguments": { "container": "web" } }));
        assert_eq!(outcome, CallOutcome::Ok(json!("ran")));
        assert_eq!(seen, Some(("docker_logs".to_string(), json!({ "container": "web" }))));
        // No arguments, and arguments put next to the action.
        let (_, seen) = routed(grouped(), "workers", json!({ "action": "list" }));
        assert_eq!(seen, Some(("workers_list".to_string(), json!({}))));
        let (_, seen) = routed(grouped(), "workers", json!({ "action": "logs", "id": "w1" }));
        assert_eq!(seen, Some(("workers_logs".to_string(), json!({ "id": "w1" }))));
        // A full name works in grouped mode too.
        let (_, seen) = routed(grouped(), "workers_list", json!({}));
        assert_eq!(seen, Some(("workers_list".to_string(), json!({}))));
        let (_, seen) = routed(grouped(), "devspro_modules", json!({}));
        assert_eq!(seen.unwrap().0, "devspro_modules");
    }

    #[test]
    fn unknown_and_hidden_actions_are_invalid_params_without_running() {
        let (outcome, seen) = routed(grouped(), "docker", json!({ "action": "nope" }));
        assert!(seen.is_none());
        match outcome {
            CallOutcome::InvalidParams(message) => {
                assert!(message.contains("list_containers") && message.contains("help"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        let read_only = || scope(ToolMode::Grouped, Some(vec!["docker"]), vec![Tier::Read]);
        let (outcome, seen) = routed(read_only(), "docker", json!({ "action": "compose_down" }));
        assert!(seen.is_none());
        match outcome {
            CallOutcome::InvalidParams(message) => {
                let valid = message.split("Valid actions:").nth(1).unwrap();
                assert!(!valid.contains("compose_down"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        let CallOutcome::InvalidParams(message) = routed(read_only(), "docker", json!({ "action": "nope" })).0 else { panic!() };
        assert!(!message.contains("compose_down"), "hidden action leaked: {message}");
        // Hidden real names and hidden groups are unknown tools.
        assert_eq!(routed(read_only(), "docker_compose_down", json!({})), (CallOutcome::UnknownTool, None));
        assert_eq!(routed(read_only(), "workers", json!({ "action": "list" })), (CallOutcome::UnknownTool, None));
        assert_eq!(routed(grouped(), "no_such", json!({})), (CallOutcome::UnknownTool, None));
        // Missing action, bad arguments.
        assert!(matches!(routed(grouped(), "docker", json!({})).0, CallOutcome::InvalidParams(_)));
        assert!(matches!(routed(grouped(), "docker", json!({ "action": "logs", "arguments": [1] })).0, CallOutcome::InvalidParams(_)));
        assert!(matches!(
            routed(grouped(), "docker", json!({ "action": "logs", "arguments": {}, "container": "x" })).0,
            CallOutcome::InvalidParams(_)
        ));
    }

    #[test]
    fn full_mode_has_no_groups_and_forwards_real_names() {
        let full = || scope(ToolMode::Full, Some(vec!["docker"]), vec![Tier::Read]);
        assert_eq!(routed(full(), "docker", json!({ "action": "logs" })), (CallOutcome::UnknownTool, None));
        // Hidden or not, a real name goes to the app, which explains a refusal.
        let (_, seen) = routed(full(), "docker_compose_down", json!({}));
        assert_eq!(seen.unwrap().0, "docker_compose_down");
    }

    #[test]
    fn a_scope_that_cant_be_read_still_forwards_real_names() {
        let mut seen = None;
        let outcome = call(Err("no database".into()), "workers_list", json!({}), |tool, _| {
            seen = Some(tool.to_string());
            CallOutcome::Ok(json!(1))
        });
        assert_eq!(outcome, CallOutcome::Ok(json!(1)));
        assert_eq!(seen.as_deref(), Some("workers_list"));
        let outcome = call(Err("no database".into()), "workers", json!({ "action": "list" }), |_, _| unreachable!());
        assert_eq!(outcome, CallOutcome::Failed("no database".into()));
    }

    #[test]
    fn help_describes_visible_actions_without_running_anything() {
        let read_only = scope(ToolMode::Grouped, Some(vec!["docker"]), vec![Tier::Read]);
        let (outcome, seen) = routed(read_only.clone(), "docker", json!({ "action": "help" }));
        assert!(seen.is_none());
        let CallOutcome::Ok(value) = outcome else { panic!("{outcome:?}") };
        let actions = value["actions"].as_array().unwrap();
        assert!(actions.iter().all(|a| a["tier"] == "read"));
        let logs = actions.iter().find(|a| a["action"] == "logs").unwrap();
        assert_eq!(logs["tool"], "docker_logs");
        assert_eq!(logs["inputSchema"]["type"], "object");
        assert!(logs["description"].as_str().unwrap().len() > 20);

        let (outcome, _) = routed(read_only.clone(), "docker", json!({ "action": "help", "arguments": { "actions": ["logs"] } }));
        let CallOutcome::Ok(value) = outcome else { panic!() };
        assert_eq!(value["actions"].as_array().unwrap().len(), 1);
        let (outcome, _) = routed(read_only, "docker", json!({ "action": "help", "arguments": { "actions": ["compose_down"] } }));
        assert!(matches!(outcome, CallOutcome::InvalidParams(_)));
    }

    #[test]
    fn invalid_arguments_come_back_with_the_schema() {
        let failing = |_: &str, _: Value| CallOutcome::Failed("invalid arguments: missing field `id`".into());
        let outcome = call(Ok(grouped()), "workers", json!({ "action": "logs" }), failing);
        let CallOutcome::Failed(message) = outcome else { panic!() };
        assert!(message.starts_with("invalid arguments: missing field `id`"));
        assert!(message.contains("Expected arguments (JSON Schema): {"), "{message}");
        assert!(!message.contains('\n') || message.lines().count() == 2);
        // Other failures are left alone.
        let other = call(Ok(grouped()), "workers", json!({ "action": "logs" }), |_, _| CallOutcome::Failed("denied".into()));
        assert_eq!(other, CallOutcome::Failed("denied".into()));
        // Full mode already shows schemas.
        let full = scope(ToolMode::Full, None, Tier::DEFAULT_GRANT.to_vec());
        let outcome = call(Ok(full), "workers_logs", json!({}), failing);
        assert_eq!(outcome, CallOutcome::Failed("invalid arguments: missing field `id`".into()));
    }

    #[test]
    fn references_and_instructions_follow_the_mode() {
        assert_eq!(reference(ToolMode::Full, "docker_list_containers"), "docker_list_containers");
        assert_eq!(reference(ToolMode::Grouped, "docker_list_containers"), "`docker` action `list_containers`");
        assert_eq!(reference(ToolMode::Grouped, "devspro_modules"), "devspro_modules");
        assert!(instructions(ToolMode::Grouped).contains("\"help\""));
        assert!(!instructions(ToolMode::Full).contains("\"help\""));
    }
}

