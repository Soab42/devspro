use super::super::registry::{done, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::apps;
use serde::Deserialize;
use serde_json::{json, Value};

/// Default and ceiling for how many published versions one call returns
/// (Node alone has hundreds).
const DEFAULT_VERSIONS: usize = 30;
const MAX_VERSIONS: usize = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionsArgs {
    id: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    id: String,
    version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallArgs {
    apps: Vec<Selection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NvmrcArgs {
    project_path: String,
    version: String,
}

fn app_id() -> Value {
    json!({ "type": "string", "description": "The app's id, from apps_list." })
}

fn versions_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": app_id(),
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_VERSIONS, "description": "How many versions to return, newest first (default 30)." }
        },
        "required": ["id"],
        "additionalProperties": false
    })
}

fn install_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "apps": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "id": app_id(),
                        "version": { "type": "string", "description": "A version from apps_live_versions or the app's listed versions; leave out for the latest." }
                    },
                    "required": ["id"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["apps"],
        "additionalProperties": false
    })
}

fn nvmrc_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "project_path": { "type": "string", "description": "Absolute path of the project folder." },
            "version": { "type": "string", "description": "Node version for `nvm use`, e.g. `20.11.1` or `lts/iron`; ideally one from apps_nvm_versions." }
        },
        "required": ["project_path", "version"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "apps_list",
            title: "List developer apps",
            description: "DevsPro's catalog of developer tools (PHP, Node, databases, nvm, Docker...): id, name, \
                          category, whether each is installed, how it would be installed, and its version \
                          choices (available_versions, or live_versions=true: ask apps_live_versions). \
                          Takes a few seconds: it asks the package manager about each app.",
            module: "apps",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| to_value(apps::apps_list()),
        },
        Tool {
            name: "apps_live_versions",
            title: "Versions an app can be installed at",
            description: "The versions the package manager currently publishes for an app that offers a version \
                          choice, newest first. Needs the network.",
            module: "apps",
            tier: Tier::Read,
            input_schema: versions_schema,
            handler: |_app, args| {
                let a: VersionsArgs = parse(args)?;
                let mut versions = apps::apps_live_versions(a.id)?;
                let total = versions.len();
                versions.truncate(a.limit.unwrap_or(DEFAULT_VERSIONS).clamp(1, MAX_VERSIONS));
                Ok(json!({ "total": total, "versions": versions }))
            },
        },
        Tool {
            name: "apps_install",
            title: "Install developer apps",
            description: "Installs one or more apps from apps_list, optionally at a given version. Package-manager \
                          installs (winget, apt...) run together behind one OS administrator prompt; others \
                          download a release or use npm. Returns each app's outcome. Can take several minutes.",
            module: "apps",
            tier: Tier::Elevated,
            input_schema: install_schema,
            handler: |app, args| {
                let a: InstallArgs = parse(args)?;
                let selections = a
                    .apps
                    .into_iter()
                    .map(|s| apps::InstallSelection { id: s.id, version: s.version })
                    .collect();
                to_value(apps::apps_install_batch(app.clone(), selections))
            },
        },
        Tool {
            name: "apps_nvm_versions",
            title: "Installed Node versions (nvm)",
            description: "The Node.js versions nvm has installed on this machine, newest first.",
            module: "apps",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |_app, _args| to_value(apps::apps_list_nvm_versions()),
        },
        Tool {
            name: "apps_write_nvmrc",
            title: "Pin a project's Node version",
            description: "Writes (or replaces) the project's `.nvmrc` with a Node version, so `nvm use` in that \
                          folder picks it.",
            module: "apps",
            tier: Tier::Write,
            input_schema: nvmrc_schema,
            handler: |_app, args| {
                let a: NvmrcArgs = parse(args)?;
                apps::apps_write_nvmrc(a.project_path, a.version).map(|_| done(".nvmrc written"))
            },
        },
    ]
}
