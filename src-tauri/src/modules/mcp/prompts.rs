//! MCP prompts: a few workflows the user can pick in their agent (often as a
//! slash command) that walk the agent through DevsPro's tools for a common
//! job. They are plain text built here, so the bridge answers `prompts/list`
//! and `prompts/get` without starting DevsPro.
//!
//! The text names tools the way the client sees them: `workers_logs` for a
//! client in full mode, "`workers` action `logs`" in grouped mode (see
//! `name_tools`).
//!
//! Each prompt names the tools it leads to; it is listed only when the client
//! may use every module those tools belong to (the same scope and disabled
//! modules `tools/list` follows), so an agent is never pointed at a tool it
//! can't see. Tiers aren't checked: a prompt that needs a tool the agent
//! lacks still helps it explain what to ask the user for.

use super::clients::ToolMode;
use super::grouped;
use super::policy::Scope;
use super::protocol::INVALID_PARAMS;
use super::registry;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub struct Argument {
    pub name: &'static str,
    pub description: &'static str,
    pub required: bool,
}

pub struct Prompt {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Every tool the text names. Decides who sees the prompt.
    pub tools: &'static [&'static str],
    pub arguments: &'static [Argument],
    /// The text, from arguments already checked against `arguments`.
    render: fn(&Args) -> Result<String, String>,
}

/// Argument values as strings, blank ones left out.
pub struct Args(Map<String, Value>);

impl Args {
    fn get(&self, name: &str) -> Option<String> {
        match self.0.get(name)? {
            Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }
}

impl Prompt {
    fn modules(&self) -> BTreeSet<&'static str> {
        let all = registry::tools();
        self.tools
            .iter()
            .filter_map(|name| all.iter().find(|t| t.name == *name).map(|t| t.module))
            .collect()
    }

    fn visible(&self, scope: &Scope) -> bool {
        self.modules().iter().all(|m| scope.module_visible(m))
    }

    fn describe(&self) -> Value {
        let arguments: Vec<Value> = self
            .arguments
            .iter()
            .map(|a| json!({ "name": a.name, "description": a.description, "required": a.required }))
            .collect();
        json!({ "name": self.name, "title": self.title, "description": self.description, "arguments": arguments })
    }
}

pub fn prompts() -> Vec<Prompt> {
    vec![
        Prompt {
            name: "setup_local_site",
            title: "Set up a local HTTPS site",
            description: "Serve a project at https://<name>.test through DevsPro's web server: a Laravel project \
                          from its folder, or any app from the local port its dev server listens on.",
            tools: &[
                "webserver_status",
                "webserver_nginx_control",
                "ssl_ca_status",
                "ssl_ca_install",
                "php_versions",
                "site_precheck",
                "site_add",
                "site_list",
            ],
            arguments: &[
                Argument {
                    name: "target",
                    description: "The Laravel project's absolute folder, or the port number the app listens on.",
                    required: true,
                },
                Argument {
                    name: "hostname",
                    description: "The hostname to use, e.g. myapp.test (default: one made from the project's name).",
                    required: false,
                },
            ],
            render: setup_local_site,
        },
        Prompt {
            name: "debug_worker",
            title: "Debug a failing worker",
            description: "Find out why one of DevsPro's background workers (a queue worker, a dev server) keeps \
                          failing or stopping, fix it and restart it.",
            tools: &["workers_list", "workers_logs", "workers_laravel_log_errors", "workers_control"],
            arguments: &[Argument {
                name: "worker",
                description: "The worker's name or id (default: look at every worker that isn't running).",
                required: false,
            }],
            render: debug_worker,
        },
        Prompt {
            name: "check_sent_email",
            title: "Check that an email was sent",
            description: "Look in DevsPro's Mail Catcher for a mail the local app should have sent (signup, \
                          password reset, notification) and read it, links included.",
            tools: &["mailcatcher_status", "mailcatcher_control", "mailcatcher_list_messages", "mailcatcher_get_message"],
            arguments: &[
                Argument { name: "to", description: "The recipient's address.", required: false },
                Argument { name: "subject", description: "Words from the subject.", required: false },
            ],
            render: check_sent_email,
        },
        Prompt {
            name: "find_port_user",
            title: "Find what is using a port",
            description: "Find the process listening on a local port (the forgotten dev server holding :3000) \
                          and, if you want, free the port.",
            tools: &["ports_list", "process_kill"],
            arguments: &[Argument { name: "port", description: "The port number, e.g. 3000.", required: true }],
            render: find_port_user,
        },
        Prompt {
            name: "inspect_llm_errors",
            title: "Inspect recent LLM trace errors",
            description: "Go through the failed LLM calls DevsPro's local trace collector recorded and explain \
                          what went wrong in each.",
            tools: &["llm_traces_status", "llm_traces_list", "llm_traces_get", "llm_traces_recent_requests"],
            arguments: &[Argument {
                name: "project",
                description: "Only traces of this project (as the app reports it).",
                required: false,
            }],
            render: inspect_llm_errors,
        },
    ]
}

/// The `prompts/list` answer for one client.
pub fn list(scope: &Scope) -> Vec<Value> {
    prompts().iter().filter(|p| p.visible(scope)).map(Prompt::describe).collect()
}

/// The `prompts/get` answer. A prompt this client can't see is reported as
/// unknown, like a tool outside its scope.
pub fn get(scope: &Scope, name: &str, arguments: &Value) -> Result<Value, (i64, String)> {
    let all = prompts();
    let Some(prompt) = all.iter().find(|p| p.name == name && p.visible(scope)) else {
        return Err((INVALID_PARAMS, format!("Unknown prompt: {name}")));
    };
    let args = match arguments {
        Value::Null => Args(Map::new()),
        Value::Object(map) => Args(map.clone()),
        _ => return Err((INVALID_PARAMS, "prompt arguments must be an object".to_string())),
    };
    for argument in prompt.arguments.iter().filter(|a| a.required) {
        if args.get(argument.name).is_none() {
            return Err((INVALID_PARAMS, format!("the {name} prompt needs the `{}` argument", argument.name)));
        }
    }
    let text = (prompt.render)(&args).map_err(|e| (INVALID_PARAMS, e))?;
    let text = name_tools(&text, prompt.tools, scope.client.tool_mode);
    Ok(json!({
        "description": prompt.description,
        "messages": [{ "role": "user", "content": { "type": "text", "text": text } }],
    }))
}

/// The text with each of `tools` named as a client in `mode` calls it. The
/// texts are written with full tool names; whole words only, so
/// `workers_logs` isn't touched inside a longer name.
fn name_tools(text: &str, tools: &[&str], mode: ToolMode) -> String {
    if mode == ToolMode::Full {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if tools.contains(&word.as_str()) {
            out.push_str(&grouped::reference(mode, word));
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn setup_local_site(args: &Args) -> Result<String, String> {
    let target = args.get("target").unwrap_or_default();
    let hostname = match args.get("hostname") {
        Some(h) => format!("Use the hostname `{h}`."),
        None => "Pick a short hostname ending in `.test`, made from the project's name.".to_string(),
    };
    let (what, precheck, add) = match target.parse::<u16>() {
        Ok(port) if port > 0 => (
            format!("the app listening on local port {port}"),
            format!(
                "Call site_precheck with the hostname and port {port}. If nothing listens on the port yet, \
                 tell me: the app's dev server may need starting first."
            ),
            format!("Call site_add with backend `port`, the hostname and port {port}."),
        ),
        _ => (
            format!("the Laravel project in `{target}`"),
            format!(
                "Call site_precheck with the hostname and project_path `{target}`. If it isn't a Laravel \
                 project (no artisan or public/index.php), stop and tell me. If the project needs a particular \
                 PHP version (composer.json), pick an installed one from php_versions."
            ),
            format!("Call site_add with backend `laravel`, the hostname, project_path `{target}` and, if needed, php_version."),
        ),
    };
    Ok(format!(
        "Set up a local HTTPS site in DevsPro for {what}. {hostname}\n\n\
         1. Call webserver_status. If the web server isn't installed, tell me; if it's stopped, start it with \
         webserver_nginx_control.\n\
         2. Call ssl_ca_status. If DevsPro's root CA isn't trusted yet, call ssl_ca_install so browsers trust \
         the site (I'll get an OS admin prompt).\n\
         3. {precheck} If the hostname already points somewhere else, stop and ask me which one to use.\n\
         4. {add} I'll get one OS admin prompt.\n\
         5. Confirm it with site_list and give me the https:// URL."
    ))
}

fn debug_worker(args: &Args) -> Result<String, String> {
    let which = match args.get("worker") {
        Some(w) => format!("the worker `{w}` (match it by name or id)"),
        None => "every worker that should be running but isn't".to_string(),
    };
    Ok(format!(
        "One of DevsPro's background workers is failing. Find out why and fix it.\n\n\
         1. Call workers_list and find {which}: its command, working directory and whether it runs.\n\
         2. Call workers_logs for it (start with tail 200) and find the first real error, not the last line.\n\
         3. If it's a Laravel command (artisan queue:work and the like) and the output only says FAIL, call \
         workers_laravel_log_errors with its working directory and the time window of the failed run.\n\
         4. Explain the cause. If it's in the project's code or config, fix it there. Don't change the \
         worker's command without asking me.\n\
         5. Restart it with workers_control and check workers_logs again to confirm it stays up."
    ))
}

fn check_sent_email(args: &Args) -> Result<String, String> {
    let mut search = Vec::new();
    if let Some(to) = args.get("to") {
        search.push(format!("to:{to}"));
    }
    if let Some(subject) = args.get("subject") {
        search.push(format!("subject:\"{subject}\""));
    }
    let search = if search.is_empty() {
        "with no search (the newest mail first)".to_string()
    } else {
        format!("with search `{}`", search.join(" "))
    };
    Ok(format!(
        "Check that the local app sent the email it should have, using DevsPro's Mail Catcher.\n\n\
         1. Call mailcatcher_status. If it isn't running, start it with mailcatcher_control. Note its SMTP \
         port.\n\
         2. Call mailcatcher_list_messages {search}.\n\
         3. For the matching mail, call mailcatcher_get_message to read its body and links (verification or \
         reset links included), and check them against what the app should send.\n\
         4. If nothing arrived: check that the app's mail settings point at 127.0.0.1 and the Mail Catcher's \
         SMTP port (for Laravel, MAIL_MAILER=smtp, MAIL_HOST, MAIL_PORT in .env), and, if the mail is queued, \
         that a queue worker is running. Tell me what you found."
    ))
}

fn find_port_user(args: &Args) -> Result<String, String> {
    let port = args.get("port").unwrap_or_default();
    let port: u16 = port
        .parse()
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| format!("`{port}` is not a port number (1-65535)"))?;
    Ok(format!(
        "Find out what is using local port {port}.\n\n\
         1. Call ports_list with port {port}.\n\
         2. Tell me the process: pid, name, command line and address it listens on (127.0.0.1 only, or every \
         interface). If nothing listens, say so.\n\
         3. Don't kill anything unless I asked to free the port. If I did, and it's one of DevsPro's own \
         workers or containers, stop it there instead. Otherwise confirm the pid with ports_list again \
         (pids are reused) and call process_kill without force first; use force only if it's still there."
    ))
}

fn inspect_llm_errors(args: &Args) -> Result<String, String> {
    let filter = match args.get("project") {
        Some(project) => format!("errors_only true and project `{project}`"),
        None => "errors_only true".to_string(),
    };
    Ok(format!(
        "Look at the LLM calls that failed recently, from DevsPro's local trace collector.\n\n\
         1. Call llm_traces_status to see whether the collector is running and how many traces it holds.\n\
         2. Call llm_traces_list with {filter} and a limit of 10.\n\
         3. For the newest few, call llm_traces_get and find the span or generation that failed: its model, \
         input, error and timing.\n\
         4. If there are no traces at all, call llm_traces_recent_requests to see whether the app's SDK \
         reaches the collector and why requests are refused.\n\
         5. For each failure, tell me when, where, the error and the likely cause and fix. Group repeats."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::mcp::clients::Client;
    use crate::modules::mcp::registry::Tier;
    use crate::modules::mcp::settings::McpSettings;

    fn scope(modules: Option<Vec<&str>>, disabled: &[&str]) -> Scope {
        Scope {
            settings: McpSettings { enabled: true, ..Default::default() },
            client: Client {
                id: "c".into(),
                name: "C".into(),
                modules: modules.map(|m| m.into_iter().map(str::to_string).collect()),
                tiers: vec![Tier::Read],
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

    fn names(list: &[Value]) -> Vec<&str> {
        list.iter().map(|p| p["name"].as_str().unwrap()).collect()
    }

    fn text(result: &Value) -> &str {
        result["messages"][0]["content"]["text"].as_str().unwrap()
    }

    #[test]
    fn every_named_tool_exists_and_is_in_the_text() {
        let all = registry::tools();
        for prompt in prompts() {
            assert!(!prompt.tools.is_empty(), "{}", prompt.name);
            for tool in prompt.tools {
                assert!(all.iter().any(|t| t.name == *tool), "{} names unknown tool {tool}", prompt.name);
            }
            let mut args = Map::new();
            for a in prompt.arguments {
                args.insert(a.name.into(), json!(if a.name == "port" { "3000" } else { "x" }));
            }
            let text = (prompt.render)(&Args(args)).unwrap();
            for tool in prompt.tools {
                assert!(text.contains(tool), "{} lists {tool} but never mentions it", prompt.name);
            }
        }
    }

    #[test]
    fn tool_names_follow_the_clients_mode() {
        let mut full = scope(None, &[]);
        full.client.tool_mode = ToolMode::Full;
        let text_of = |s: &Scope| text(&get(s, "debug_worker", &json!({ "worker": "q" })).unwrap()).to_string();
        let full_text = text_of(&full);
        assert!(full_text.contains("Call workers_list and"));
        assert!(full_text.contains("workers_laravel_log_errors"));
        let grouped_text = text_of(&scope(None, &[]));
        assert!(grouped_text.contains("Call `workers` action `list` and"), "{grouped_text}");
        assert!(grouped_text.contains("`workers` action `laravel_log_errors`"));
        assert!(!grouped_text.contains("workers_logs"));
        // Every tool of every prompt is renamed in grouped mode.
        let s = scope(None, &[]);
        for prompt in prompts() {
            let mut args = Map::new();
            for a in prompt.arguments {
                args.insert(a.name.into(), json!(if a.name == "port" { "3000" } else { "x" }));
            }
            let text = name_tools(&(prompt.render)(&Args(args)).unwrap(), prompt.tools, s.client.tool_mode);
            for tool in prompt.tools {
                let named = grouped::reference(ToolMode::Grouped, tool);
                assert!(named.contains(" action "), "{tool} isn't in a group");
                assert!(text.contains(&named), "{} doesn't name {tool} as {named}", prompt.name);
                assert!(!text.contains(&format!(" {tool}")), "{} still names {tool} plainly", prompt.name);
            }
        }
        assert_eq!(name_tools("a site_add_x site_add.", &["site_add"], ToolMode::Grouped), "a site_add_x `web_server` action `site_add`.");
    }

    #[test]
    fn names_are_unique() {
        let all = prompts();
        let set: BTreeSet<_> = all.iter().map(|p| p.name).collect();
        assert_eq!(set.len(), all.len());
    }

    #[test]
    fn listing_follows_scope_and_disabled_modules() {
        let every = list(&scope(None, &[]));
        assert_eq!(every.len(), prompts().len());
        assert!(every[0]["arguments"][0]["required"].as_bool().unwrap());

        let workers_only = list(&scope(Some(vec!["workers"]), &[]));
        assert_eq!(names(&workers_only), vec!["debug_worker"]);

        let mail_off = list(&scope(None, &["mailcatcher"]));
        assert!(!names(&mail_off).contains(&"check_sent_email"));

        let mut revoked = scope(None, &[]);
        revoked.client.revoked_at = Some("now".into());
        assert!(list(&revoked).is_empty());
    }

    #[test]
    fn get_renders_arguments() {
        let s = scope(None, &[]);
        let port = get(&s, "setup_local_site", &json!({ "target": "5173", "hostname": "shop.test" })).unwrap();
        assert!(text(&port).contains("backend `port`"));
        assert!(text(&port).contains("shop.test"));
        let laravel = get(&s, "setup_local_site", &json!({ "target": "/home/me/shop" })).unwrap();
        assert!(text(&laravel).contains("backend `laravel`"));
        assert!(text(&laravel).contains("/home/me/shop"));
        assert_eq!(laravel["messages"][0]["role"], "user");

        let mail = get(&s, "check_sent_email", &json!({ "to": "a@b.test", "subject": "Welcome" })).unwrap();
        assert!(text(&mail).contains("to:a@b.test subject:\"Welcome\""));
        let mail = get(&s, "check_sent_email", &Value::Null).unwrap();
        assert!(text(&mail).contains("no search"));
    }

    #[test]
    fn get_refuses_unknown_hidden_and_incomplete() {
        let s = scope(None, &[]);
        assert_eq!(get(&s, "nope", &Value::Null).unwrap_err().0, INVALID_PARAMS);
        assert_eq!(get(&s, "find_port_user", &json!({})).unwrap_err().0, INVALID_PARAMS);
        assert_eq!(get(&s, "find_port_user", &json!({ "port": " " })).unwrap_err().0, INVALID_PARAMS);
        assert_eq!(get(&s, "find_port_user", &json!({ "port": "99999" })).unwrap_err().0, INVALID_PARAMS);
        assert!(get(&s, "find_port_user", &json!({ "port": 3000 })).is_ok());
        assert_eq!(get(&s, "find_port_user", &json!([1])).unwrap_err().0, INVALID_PARAMS);
        let workers_only = scope(Some(vec!["workers"]), &[]);
        assert_eq!(get(&workers_only, "find_port_user", &json!({ "port": "3000" })).unwrap_err().0, INVALID_PARAMS);
    }
}
