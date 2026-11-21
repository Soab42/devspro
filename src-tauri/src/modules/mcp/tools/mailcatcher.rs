use super::super::registry::{block_on, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::mailcatcher::{self, Backend};
use serde::Deserialize;
use serde_json::{json, Value};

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
    backend: Option<Backend>,
    smtp_port: Option<u16>,
    http_port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsArgs {
    start_with_app: Option<bool>,
    keep_running: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UninstallArgs {
    #[serde(default)]
    delete_mail: bool,
}

fn control_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["start", "stop"] },
            "backend": {
                "type": "string",
                "enum": ["native", "docker"],
                "description": "Start only: `native` runs DevsPro's built-in Mailpit (install it first with mailcatcher_install), `docker` runs it in a container. Default: the one last used."
            },
            "smtp_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Start only: SMTP port apps send mail to (default: the last used, 1025 unless changed)." },
            "http_port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Start only: web UI port (default: the last used, 8025 unless changed)." }
        },
        "required": ["action"],
        "additionalProperties": false
    })
}

fn options_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "start_with_app": { "type": "boolean", "description": "Start the mail catcher whenever DevsPro starts." },
            "keep_running": { "type": "boolean", "description": "Leave it running when DevsPro quits." }
        },
        "additionalProperties": false
    })
}

fn uninstall_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "delete_mail": { "type": "boolean", "description": "Also delete the mail the built-in Mailpit caught (default false: kept)." }
        },
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "mailcatcher_status",
            title: "Mail catcher status",
            description: "State of DevsPro's Mail Catcher (Mailpit): off, running (DevsPro's own, built-in or \
                          Docker), external (a Mailpit DevsPro didn't start) or conflict (another program holds \
                          a port); its SMTP and web UI ports and URL, whether the built-in binary is installed, \
                          whether a container exists, and the start-with-app / keep-running settings. Call this \
                          before the other mailcatcher tools.",
            module: "mailcatcher",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| mailcatcher::mailcatcher_status(app.clone()).and_then(to_value),
        },
        Tool {
            name: "mailcatcher_control",
            title: "Start or stop the mail catcher",
            description: "Starts the Mail Catcher (Mailpit) on the given backend and ports, or stops it, and \
                          returns the new status. Start fails if a port is taken (status says by what) or if \
                          the `native` backend isn't installed (mailcatcher_install). Stop only stops a \
                          Mailpit DevsPro started; an external one is refused. Starting on different ports or \
                          backend stops DevsPro's running one first.",
            module: "mailcatcher",
            tier: Tier::Write,
            input_schema: control_schema,
            handler: |app, args| {
                let a: ControlArgs = parse(args)?;
                match a.action {
                    Action::Start => {
                        let now = mailcatcher::mailcatcher_status(app.clone())?;
                        mailcatcher::mailcatcher_start(
                            app.clone(),
                            a.backend.unwrap_or(now.backend),
                            a.smtp_port.unwrap_or(now.smtp_port),
                            a.http_port.unwrap_or(now.http_port),
                        )
                    }
                    Action::Stop => {
                        if a.backend.is_some() || a.smtp_port.is_some() || a.http_port.is_some() {
                            return Err("backend, smtp_port and http_port only apply to start".to_string());
                        }
                        mailcatcher::mailcatcher_stop(app.clone())
                    }
                }
                .and_then(to_value)
            },
        },
        Tool {
            name: "mailcatcher_set_options",
            title: "Change mail catcher settings",
            description: "Sets whether the Mail Catcher starts with DevsPro and whether it keeps running after \
                          DevsPro quits. Anything left out keeps its current value. Returns the new status.",
            module: "mailcatcher",
            tier: Tier::Write,
            input_schema: options_schema,
            handler: |app, args| {
                let a: OptionsArgs = parse(args)?;
                let now = mailcatcher::mailcatcher_status(app.clone())?;
                mailcatcher::mailcatcher_set_options(
                    app.clone(),
                    a.start_with_app.unwrap_or(now.start_with_app),
                    a.keep_running.unwrap_or(now.keep_running),
                )
                .and_then(to_value)
            },
        },
        Tool {
            name: "mailcatcher_install",
            title: "Install the built-in Mailpit",
            description: "Downloads the pinned Mailpit release from GitHub into DevsPro's data folder (checksum \
                          verified; no admin rights needed) so the `native` backend can run without Docker. \
                          Doesn't start it: use mailcatcher_control afterwards. Returns the new status.",
            module: "mailcatcher",
            tier: Tier::Write,
            input_schema: no_arguments,
            handler: |app, _args| block_on(mailcatcher::mailcatcher_install(app.clone())).and_then(to_value),
        },
        Tool {
            name: "mailcatcher_uninstall",
            title: "Uninstall the built-in Mailpit",
            description: "Stops DevsPro's built-in Mailpit if it is running, deletes the downloaded binary (and, \
                          with delete_mail, the mail it caught), and turns start-with-app and keep-running off. \
                          The Docker container, if any, is untouched (see mailcatcher_remove_container).",
            module: "mailcatcher",
            tier: Tier::Destructive,
            input_schema: uninstall_schema,
            handler: |app, args| {
                let a: UninstallArgs = parse(args)?;
                mailcatcher::mailcatcher_uninstall(app.clone(), a.delete_mail).and_then(to_value)
            },
        },
        Tool {
            name: "mailcatcher_remove_container",
            title: "Remove the mail catcher container",
            description: "Stops and deletes DevsPro's Mailpit Docker container together with the mail stored in \
                          it. The built-in binary is untouched. Returns the new status.",
            module: "mailcatcher",
            tier: Tier::Destructive,
            input_schema: no_arguments,
            handler: |app, _args| mailcatcher::mailcatcher_remove_container(app.clone()).and_then(to_value),
        },
    ]
}
