use super::super::registry::{done, no_arguments, parse, to_value, Tier, Tool};
use crate::modules::memory::{self, AppDef, AppKind, AppState};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

/// Default and ceiling for app rows and reset-preview processes per call.
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotArgs {
    #[serde(default)]
    running_only: bool,
    search: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdsArgs {
    ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ServiceAction {
    Start,
    Stop,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceArgs {
    ids: Vec<String>,
    action: ServiceAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppsSetArgs {
    apps: Vec<AppDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchdogArgs {
    enabled: Option<bool>,
    threshold_pct: Option<u8>,
    prefer_idle: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DropCachesArgs {
    #[serde(default)]
    reclaim_swap: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewArgs {
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetArgs {
    processes: Vec<(u32, u64)>,
}

fn limit(requested: Option<usize>) -> usize {
    requested.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

fn limit_schema(what: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "description": format!("How many {what} to return (default 50), largest RAM first.") })
}

fn app_ids(what: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "minItems": 1, "description": format!("{what} ids (`id` from memory_snapshot).") })
}

fn snapshot_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "running_only": { "type": "boolean", "description": "Leave out apps that are off (default false)." },
            "search": { "type": "string", "description": "Only apps whose name, id or category contains this (case-insensitive)." },
            "limit": limit_schema("apps")
        },
        "additionalProperties": false
    })
}

fn ids_schema() -> Value {
    json!({ "type": "object", "properties": { "ids": app_ids("App") }, "required": ["ids"], "additionalProperties": false })
}

fn id_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "id": { "type": "string", "description": "App id (`id` from memory_snapshot)." } },
        "required": ["id"],
        "additionalProperties": false
    })
}

fn service_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "ids": app_ids("Service app"),
            "action": { "type": "string", "enum": ["start", "stop"] }
        },
        "required": ["ids", "action"],
        "additionalProperties": false
    })
}

fn apps_set_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "apps": {
                "type": "array",
                "description": "The WHOLE app list: it replaces the current one, so start from memory_apps_get and change that.",
                "items": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "pattern": "^[a-z0-9-]{1,64}$", "description": "Unique slug." },
                        "name": { "type": "string" },
                        "category": { "type": "string", "enum": ["Browsers", "Communication", "Dev", "Creative", "Servers", "Background", "Other"] },
                        "kind": { "type": "string", "enum": ["process", "flatpak", "service"] },
                        "matcher": { "type": "string", "minLength": 3, "description": "Text found in the command line of the app's processes; how it is measured and (for `process`) stopped." },
                        "start": { "type": ["string", "null"], "description": "`process` only: shell command that starts it, run detached." },
                        "flatpak_id": { "type": ["string", "null"], "description": "`flatpak` only (Linux): the application id." },
                        "service": { "type": ["string", "null"], "description": "`service` only: the systemd unit (Windows: the service name)." }
                    },
                    "required": ["id", "name", "category", "kind", "matcher"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["apps"],
        "additionalProperties": false
    })
}

fn watchdog_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "enabled": { "type": "boolean", "description": "Turn the RAM watchdog on or off." },
            "threshold_pct": { "type": "integer", "minimum": 50, "maximum": 99, "description": "Act at or above this RAM use, in percent." },
            "prefer_idle": { "type": "boolean", "description": "Close the largest idle app when there is one, rather than the largest." }
        },
        "additionalProperties": false
    })
}

fn drop_caches_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "reclaim_swap": { "type": "boolean", "description": "Linux only: also pull swapped-out memory back into RAM (default false). Refused when there isn't enough free RAM." }
        },
        "additionalProperties": false
    })
}

fn preview_schema() -> Value {
    json!({ "type": "object", "properties": { "limit": limit_schema("processes") }, "additionalProperties": false })
}

fn reset_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "processes": {
                "type": "array",
                "minItems": 1,
                "items": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "minItems": 2, "maxItems": 2 },
                "description": "[pid, start_time] pairs, exactly as memory_reset_preview lists them."
            }
        },
        "required": ["processes"],
        "additionalProperties": false
    })
}

/// The kind of each requested app as the latest sample sees it, so a tool can
/// refuse ids that belong to the other tier's tool before anything happens.
/// Unknown ids are let through: the command itself reports them.
fn service_ids(app: &AppHandle, ids: &[String]) -> Result<Vec<String>, String> {
    let snapshot = memory::memory_snapshot(app.state(), app.state())?;
    Ok(snapshot
        .apps
        .iter()
        .filter(|row| row.kind == AppKind::Service && ids.contains(&row.id))
        .map(|row| row.id.clone())
        .collect())
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "memory_snapshot",
            title: "RAM use by app",
            description: "Current RAM and swap use, and the apps using it: each app (from DevsPro's app list, or \
                          detected running) with id, kind (process / flatpak / service), state (on / idle / off), \
                          RAM MB, CPU %, process count, whether it can be started, needs admin (services) or is \
                          protected (never stopped). Also the watchdog settings and what this OS supports. Apps \
                          are sorted by RAM, cut at `limit`; `apps_total` is the count before that.",
            module: "memory",
            tier: Tier::Read,
            input_schema: snapshot_schema,
            handler: |app, args| {
                let a: SnapshotArgs = parse(args)?;
                let mut snapshot = memory::memory_snapshot(app.state(), app.state())?;
                let needle = a.search.map(|s| s.to_lowercase()).filter(|s| !s.is_empty());
                snapshot.apps.retain(|row| {
                    (!a.running_only || row.state != AppState::Off)
                        && needle.as_deref().is_none_or(|n| {
                            [&row.name, &row.id, &row.category].iter().any(|t| t.to_lowercase().contains(n))
                        })
                });
                snapshot.apps.sort_by_key(|row| std::cmp::Reverse(row.ram_mb));
                let total = snapshot.apps.len();
                snapshot.apps.truncate(limit(a.limit));
                let mut value = to_value(snapshot)?;
                value["apps_total"] = json!(total);
                Ok(value)
            },
        },
        Tool {
            name: "memory_stop_apps",
            title: "Stop apps to free RAM",
            description: "Stops running apps (not services — use memory_service_control for those): every process \
                          of each app is asked to exit and, if still running 5 s later, killed (a Flatpak app via \
                          `flatpak kill`). Unsaved work in them is lost. Protected apps (desktop session, DevsPro) \
                          are refused. Returns one result per id.",
            module: "memory",
            tier: Tier::Destructive,
            input_schema: ids_schema,
            handler: |app, args| {
                let a: IdsArgs = parse(args)?;
                let services = service_ids(app, &a.ids)?;
                if !services.is_empty() {
                    return Err(format!(
                        "{} are services; stop them with memory_service_control",
                        services.join(", ")
                    ));
                }
                memory::memory_stop(app.clone(), app.state(), app.state(), a.ids).and_then(to_value)
            },
        },
        Tool {
            name: "memory_start_app",
            title: "Start an app",
            description: "Starts an app that is off, with the start command (or Flatpak id) saved for it in \
                          DevsPro's app list — only apps with can_start true in memory_snapshot. Not for \
                          services: use memory_service_control.",
            module: "memory",
            tier: Tier::Write,
            input_schema: id_schema,
            handler: |app, args| {
                let a: IdArgs = parse(args)?;
                if !service_ids(app, std::slice::from_ref(&a.id))?.is_empty() {
                    return Err(format!("{} is a service; start it with memory_service_control", a.id));
                }
                memory::memory_start(app.clone(), app.state(), app.state(), a.id).and_then(to_value)
            },
        },
        Tool {
            name: "memory_service_control",
            title: "Start or stop service apps",
            description: "Starts or stops apps of kind `service` (systemd units on Linux, Windows services) from \
                          DevsPro's app list. Goes through the OS administrator prompt, which the user has to \
                          answer. System services DevsPro protects are refused. Returns one result per id.",
            module: "memory",
            tier: Tier::Elevated,
            input_schema: service_schema,
            handler: |app, args| {
                let a: ServiceArgs = parse(args)?;
                let services = service_ids(app, &a.ids)?;
                let others: Vec<&str> = a.ids.iter().filter(|id| !services.contains(id)).map(String::as_str).collect();
                if !others.is_empty() {
                    return Err(format!(
                        "{} are not services (or not in the list); use memory_stop_apps / memory_start_app",
                        others.join(", ")
                    ));
                }
                match a.action {
                    ServiceAction::Stop => memory::memory_stop(app.clone(), app.state(), app.state(), a.ids).and_then(to_value),
                    ServiceAction::Start => {
                        let mut results = Vec::with_capacity(a.ids.len());
                        for id in a.ids {
                            results.push(memory::memory_start(app.clone(), app.state(), app.state(), id)?);
                        }
                        to_value(results)
                    }
                }
            },
        },
        Tool {
            name: "memory_apps_get",
            title: "Read the Memory app list",
            description: "DevsPro's editable list of known apps: id, name, category, kind, the command-line text \
                          that identifies its processes, and how to start it (command, Flatpak id or service).",
            module: "memory",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| memory::memory_apps_get(app.state()).and_then(to_value),
        },
        Tool {
            name: "memory_apps_set",
            title: "Replace the Memory app list",
            description: "Saves a new app list, replacing the whole current one (read it with memory_apps_get \
                          and send it back changed; anything left out is removed). Start commands saved here are \
                          later run by memory_start_app, so the user approves each call.",
            module: "memory",
            tier: Tier::Exec,
            input_schema: apps_set_schema,
            handler: |app, args| {
                let a: AppsSetArgs = parse(args)?;
                memory::memory_apps_set(app.state(), app.state(), a.apps).map(|_| done("app list saved"))
            },
        },
        Tool {
            name: "memory_watchdog_status",
            title: "RAM watchdog settings and log",
            description: "The RAM watchdog's settings (enabled, threshold %, prefer idle) and its recent actions: \
                          which app it closed when, how much RAM it held and why.",
            module: "memory",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| {
                let config = memory::memory_watchdog_get(app.state())?;
                let log = memory::memory_watchdog_log(app.clone())?;
                Ok(json!({ "config": to_value(config)?, "log": to_value(log)? }))
            },
        },
        Tool {
            name: "memory_watchdog_set",
            title: "Change RAM watchdog settings",
            description: "Changes the RAM watchdog, a background check that, when enabled and RAM use reaches the \
                          threshold, closes the largest (or largest idle) non-service, unprotected app on its own. \
                          Anything left out keeps its current value. Returns the saved settings. Turning it on \
                          lets DevsPro close apps later without asking, so the user approves each call.",
            module: "memory",
            tier: Tier::Destructive,
            input_schema: watchdog_schema,
            handler: |app, args| {
                let a: WatchdogArgs = parse(args)?;
                let mut config = memory::memory_watchdog_get(app.state())?;
                if let Some(enabled) = a.enabled {
                    config.enabled = enabled;
                }
                if let Some(threshold) = a.threshold_pct {
                    config.threshold_pct = threshold;
                }
                if let Some(prefer_idle) = a.prefer_idle {
                    config.prefer_idle = prefer_idle;
                }
                memory::memory_watchdog_set(app.state(), config).and_then(to_value)
            },
        },
        Tool {
            name: "memory_drop_caches",
            title: "Drop memory caches",
            description: "Frees the OS file cache (Linux page cache; Windows standby list) and, with \
                          reclaim_swap on Linux, moves swapped-out memory back into RAM. Goes through the OS \
                          administrator prompt. Nothing is lost, but the next disk reads are slower for a while.",
            module: "memory",
            tier: Tier::Elevated,
            input_schema: drop_caches_schema,
            handler: |app, args| {
                let a: DropCachesArgs = parse(args)?;
                memory::memory_drop_caches(app.clone(), a.reclaim_swap).and_then(to_value)
            },
        },
        Tool {
            name: "memory_reset_preview",
            title: "Preview a full memory reset",
            description: "Every process of the user's that a full reset could end (everything not protected), with \
                          pid, start_time, name, command line, RAM and the app it belongs to, largest app groups \
                          first, cut at `limit` (`processes_total` is the full count); plus the running service \
                          units. Pick from it for memory_reset.",
            module: "memory",
            tier: Tier::Read,
            input_schema: preview_schema,
            handler: |app, args| {
                let a: PreviewArgs = parse(args)?;
                let mut preview = memory::memory_reset_preview(app.state(), app.state())?;
                let total = preview.processes.len();
                preview.processes.truncate(limit(a.limit));
                let mut value = to_value(preview)?;
                value["processes_total"] = json!(total);
                Ok(value)
            },
        },
        Tool {
            name: "memory_reset",
            title: "End processes from a reset preview",
            description: "Ends the given processes ([pid, start_time] pairs from memory_reset_preview): asked to \
                          exit, killed a second later if still running. Each is checked again first — a reused \
                          pid, a protected process or another user's is skipped. Unsaved work is lost. Services \
                          and caches are not touched here: use memory_service_control and memory_drop_caches.",
            module: "memory",
            tier: Tier::Destructive,
            input_schema: reset_schema,
            handler: |app, args| {
                let a: ResetArgs = parse(args)?;
                let request = memory::ResetRequest { processes: a.processes, services: Vec::new(), drop_caches: false };
                memory::memory_reset(app.clone(), app.state(), app.state(), request).and_then(to_value)
            },
        },
    ]
}
