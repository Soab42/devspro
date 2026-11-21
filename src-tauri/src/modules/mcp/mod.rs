//! MCP: lets AI agents (Claude Code, Codex, Gemini CLI, Cursor…) use DevsPro's
//! features through tool calls — and only through tool calls. An agent gets no
//! shell, no database file and no code; every tool runs one of the same Rust
//! functions the UI invokes, behind a policy gate.
//!
//! Agents connect over stdio: their MCP config runs
//! `devspro --mcp-stdio --client <id>`, a small bridge (`bridge`) that never
//! starts Tauri. It answers what it can on its own and, when a tool is actually
//! called, starts DevsPro in the background (`--background`) if it isn't
//! running, then forwards the call to the endpoint inside the app (`server`).
//!
//! - `registry` + `tools/`: the catalog; `policy`: who may call what;
//!   `clients`: paired agents and their tokens; `audit`: what they did.
//! - `protocol`: MCP itself, dual-era (legacy `initialize` and 2026-07-28).

pub mod audit;
pub mod bridge;
pub mod clients;
mod http;
pub mod paths;
pub mod policy;
pub mod protocol;
pub mod registry;
pub mod server;
pub mod settings;
mod tools;

use registry::Tier;
use serde::Serialize;
use settings::McpSettings;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State};

/// The bridge runs instead of the app when this is among the arguments.
pub const STDIO_FLAG: &str = "--mcp-stdio";

/// Starts DevsPro to the tray with no window: how the bridge launches it.
pub const BACKGROUND_FLAG: &str = "--background";

pub fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().skip(1).any(|a| a == flag)
}

/// Whether this process was started with `--background`.
pub fn launched_in_background() -> bool {
    has_flag(&std::env::args().collect::<Vec<_>>(), BACKGROUND_FLAG)
}

/// Sent after an agent changes something, so a page that is open shows it
/// without the user refreshing. `module` is the frontend's module id
/// (`src/app/ModuleRegistry.ts`), e.g. "workers".
pub const CHANGED_EVENT: &str = "mcp://changed";

#[derive(Debug, Clone, Serialize)]
pub struct Changed<'a> {
    pub module: &'a str,
}

pub fn notify_changed(app: &AppHandle, module: &str) {
    let _ = app.emit(CHANGED_EVENT, Changed { module });
}

/// Whether DevsPro has been unlocked since it started, for the "after first
/// unlock" lock mode. One app per process, so process-wide.
static UNLOCKED_SINCE_START: AtomicBool = AtomicBool::new(false);

pub fn note_unlocked() {
    UNLOCKED_SINCE_START.store(true, Ordering::Relaxed);
}

#[derive(Default)]
pub struct McpState {
    /// A tokio mutex: starting awaits the bind, and it also serialises
    /// start and stop.
    running: tokio::sync::Mutex<Option<server::ServerHandle>>,
}

fn app_data(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Running calls
// ---------------------------------------------------------------------------

struct AppBackend {
    app: AppHandle,
}

impl server::Backend for AppBackend {
    fn call(&self, token: &str, tool_name: &str, arguments: serde_json::Value) -> server::Reply {
        use server::Reply;
        let started = Instant::now();
        let Ok(app_data) = app_data(&self.app) else {
            return Reply::ToolError { message: "could not find DevsPro's data directory".into() };
        };
        let settings = settings::load(&app_data);
        let db = self.app.state::<crate::db::Db>();
        // Gathered under one short lock and released before the tool runs:
        // tools lock the database themselves.
        let (client, disabled, unlocked) = {
            let Ok(conn) = db.0.lock() else {
                return Reply::ToolError { message: "DevsPro's database is unavailable".into() };
            };
            let client = clients::authenticate(&conn, token).ok().flatten();
            let disabled =
                policy::parse_disabled_modules(crate::modules::settings::get(&conn, "disabled_modules").as_deref());
            (client, disabled, crate::auth::is_unlocked(&conn))
        };
        let Some(client) = client else {
            return Reply::Unauthorized;
        };
        let Some(tool) = registry::find(tool_name) else {
            return Reply::UnknownTool;
        };
        let audit = |outcome: audit::Outcome, message: Option<&str>| {
            if let Ok(conn) = db.0.lock() {
                audit::record(&conn, &client.id, tool.name, &arguments, outcome, message, started.elapsed().as_millis());
                clients::touch(&conn, &client.id);
            }
        };
        if !settings.enabled {
            let message = "DevsPro's MCP server is turned off; the user can turn it on in DevsPro → MCP Server";
            audit(audit::Outcome::Denied, Some(message));
            return Reply::Denied { message: message.into() };
        }
        if unlocked {
            note_unlocked();
        }
        let lock = policy::LockState {
            locked: !unlocked,
            unlocked_since_start: UNLOCKED_SINCE_START.load(Ordering::Relaxed),
        };
        match policy::decide(&settings, &client, &tool, &disabled, lock) {
            policy::Decision::Deny(message) => {
                audit(audit::Outcome::Denied, Some(&message));
                Reply::Denied { message }
            }
            policy::Decision::NeedsApproval => {
                // Approval prompts arrive with the tools that need them.
                let message = "this tool needs the user's approval, which this version of DevsPro can't ask for yet";
                audit(audit::Outcome::Denied, Some(message));
                Reply::Denied { message: message.into() }
            }
            policy::Decision::Allow => match (tool.handler)(&self.app, arguments.clone()) {
                Ok(value) => {
                    audit(audit::Outcome::Ok, None);
                    if !matches!(tool.tier, Tier::Read | Tier::Secret) {
                        notify_changed(&self.app, tool.module);
                    }
                    Reply::Ok { value }
                }
                Err(message) => {
                    audit(audit::Outcome::Error, Some(&message));
                    Reply::ToolError { message }
                }
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Server lifecycle
// ---------------------------------------------------------------------------

fn write_runtime(app_data: &std::path::Path, port: u16) -> Result<(), String> {
    let file = paths::runtime_file(app_data);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::json!({ "port": port, "pid": std::process::id() }).to_string();
    std::fs::write(file, text).map_err(|e| format!("could not record the MCP port: {e}"))
}

async fn start_server(app: &AppHandle) -> Result<u16, String> {
    let state = app.state::<McpState>();
    let mut running = state.running.lock().await;
    if let Some(handle) = running.as_ref() {
        return Ok(handle.port);
    }
    let app_data = app_data(app)?;
    let settings = settings::load(&app_data);
    let backend = Arc::new(AppBackend { app: app.clone() });
    let handle = server::start(settings.port, backend)
        .await
        .map_err(|e| format!("could not start the MCP server: {e}"))?;
    let port = handle.port;
    if let Err(e) = write_runtime(&app_data, port) {
        handle.stop();
        return Err(e);
    }
    *running = Some(handle);
    Ok(port)
}

async fn stop_server(app: &AppHandle) {
    let state = app.state::<McpState>();
    if let Some(handle) = state.running.lock().await.take() {
        handle.stop();
    }
    if let Ok(dir) = app_data(app) {
        let _ = std::fs::remove_file(paths::runtime_file(&dir));
    }
}

pub fn on_startup(app: &AppHandle) {
    let Ok(dir) = app_data(app) else { return };
    paths::check_matches(&dir);
    if !launched_in_background() {
        on_user_open(app);
    }
    if let Ok(conn) = app.state::<crate::db::Db>().0.lock() {
        if crate::auth::is_unlocked(&conn) {
            note_unlocked();
        }
    }
    if settings::load(&dir).enabled {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = start_server(&app).await {
                eprintln!("MCP: {e}");
            }
        });
    }
}

/// The user opened DevsPro themselves: lifts a "don't let agents start
/// DevsPro" block left by an earlier quit.
pub fn on_user_open(app: &AppHandle) {
    if let Ok(dir) = app_data(app) {
        let _ = std::fs::remove_file(paths::paused_marker(&dir));
    }
}

pub fn on_exit(app: &AppHandle) {
    if let Ok(mut running) = app.state::<McpState>().running.try_lock() {
        if let Some(handle) = running.take() {
            handle.stop();
        }
    }
    if let Ok(dir) = app_data(app) {
        let _ = std::fs::remove_file(paths::runtime_file(&dir));
    }
}

// ---------------------------------------------------------------------------
// Commands (for the MCP Server page)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatus {
    pub settings: McpSettings,
    pub running: bool,
    pub port: Option<u16>,
    /// The user blocked agents from starting DevsPro when they last quit.
    pub paused: bool,
}

async fn status(app: &AppHandle) -> Result<McpStatus, String> {
    let dir = app_data(app)?;
    let port = app.state::<McpState>().running.lock().await.as_ref().map(|h| h.port);
    Ok(McpStatus {
        settings: settings::load(&dir),
        running: port.is_some(),
        port,
        paused: paths::paused_marker(&dir).exists(),
    })
}

#[tauri::command]
pub async fn mcp_status(app: AppHandle) -> Result<McpStatus, String> {
    status(&app).await
}

/// Saves the settings and starts, stops or restarts the server to match.
#[tauri::command]
pub async fn mcp_settings_set(app: AppHandle, settings: McpSettings) -> Result<McpStatus, String> {
    let dir = app_data(&app)?;
    let before = settings::load(&dir);
    settings::save(&dir, &settings)?;
    if !settings.enabled || settings.port != before.port {
        stop_server(&app).await;
    }
    if settings.enabled {
        start_server(&app).await?;
    }
    status(&app).await
}

#[tauri::command(async)]
pub fn mcp_clients_list(db: State<crate::db::Db>) -> Result<Vec<clients::Client>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::list(&conn)
}

/// `tiers` defaults to everything but secrets; `modules` None is every module.
#[tauri::command(async)]
pub fn mcp_client_pair(
    app: AppHandle,
    db: State<crate::db::Db>,
    name: String,
    modules: Option<Vec<String>>,
    tiers: Option<Vec<Tier>>,
) -> Result<clients::Client, String> {
    let dir = app_data(&app)?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::pair(&conn, &dir, &name, modules, tiers.unwrap_or_else(|| Tier::DEFAULT_GRANT.to_vec()))
}

#[tauri::command(async)]
pub fn mcp_client_update(
    db: State<crate::db::Db>,
    id: String,
    modules: Option<Vec<String>>,
    tiers: Vec<Tier>,
) -> Result<clients::Client, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::update_scope(&conn, &id, modules, tiers)
}

#[tauri::command(async)]
pub fn mcp_client_revoke(app: AppHandle, db: State<crate::db::Db>, id: String) -> Result<(), String> {
    let dir = app_data(&app)?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::revoke(&conn, &dir, &id)
}

#[tauri::command(async)]
pub fn mcp_audit_recent(db: State<crate::db::Db>, limit: Option<u32>) -> Result<Vec<audit::Entry>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    audit::recent(&conn, limit.unwrap_or(100))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_are_found_after_the_program_name_only() {
        assert!(has_flag(&args(&["devspro", "--background"]), BACKGROUND_FLAG));
        assert!(has_flag(&args(&["devspro", "--x", "--mcp-stdio"]), STDIO_FLAG));
        assert!(!has_flag(&args(&["devspro"]), BACKGROUND_FLAG));
        // argv[0] is the program, never a flag, even if a path happens to match.
        assert!(!has_flag(&args(&["--background"]), BACKGROUND_FLAG));
    }
}
