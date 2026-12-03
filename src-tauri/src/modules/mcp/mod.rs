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
//! - `grouped`: by default an agent sees ~16 grouped tools (`docker` with an
//!   `action`…) instead of every tool; per agent the user can choose "full".
//! - `protocol`: MCP itself, dual-era (legacy `initialize` and 2026-07-28);
//!   `prompts` and `resources`: the workflow prompts and resource templates.
//! - Direct HTTP (Advanced, off by default): the same MCP session served by
//!   the app at `/mcp`, for agents that can't start a process.

mod agent;
pub mod approval;
pub mod audit;
pub mod bridge;
pub mod clients;
pub mod connect;
pub mod enforce;
pub mod grouped;
pub mod guard;
mod http;
pub mod paths;
pub mod policy;
pub mod prompts;
pub mod protocol;
pub mod registry;
pub mod resources;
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

thread_local! {
    /// The paired client whose call is running on this thread.
    static CALLER: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` (a tool handler) with `client_id` as the caller `current_caller`
/// reports. Handlers run on the blocking thread that made the call, so a
/// thread-local reaches them without every handler taking another argument.
fn with_caller<T>(client_id: &str, f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CALLER.with(|c| *c.borrow_mut() = None);
        }
    }
    CALLER.with(|c| *c.borrow_mut() = Some(client_id.to_string()));
    let _reset = Reset;
    f()
}

/// The paired client (agent) whose tool call is running, for tools that keep
/// per-agent state (SFTP sessions). None outside a tool call.
pub fn current_caller() -> Option<String> {
    CALLER.with(|c| c.borrow().clone())
}

/// Whether an SFTP session is an agent's (opened by `sftp_connect` over MCP)
/// rather than the user's, so the idle timeout's warning leaves it out.
pub fn is_agent_sftp_session(session: &str) -> bool {
    tools::sftp::is_agent_session(session)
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
    /// Calls waiting for the user's approval.
    approvals: approval::Approvals,
}

fn app_data(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

/// What this token's client may see, for the list answers. None when no
/// active client has the token. The bridge calls it with a read-only
/// connection, the app with its own.
pub(crate) fn load_scope(
    conn: &rusqlite::Connection,
    app_data: &std::path::Path,
    token: &str,
) -> Result<Option<policy::Scope>, String> {
    let Some(client) = clients::authenticate(conn, token)? else {
        return Ok(None);
    };
    Ok(Some(policy::Scope {
        settings: settings::load(app_data),
        client,
        disabled_modules: policy::parse_disabled_modules(
            crate::modules::settings::get(conn, "disabled_modules").as_deref(),
        ),
    }))
}

// ---------------------------------------------------------------------------
// Running calls
// ---------------------------------------------------------------------------

struct AppBackend {
    app: AppHandle,
}

impl server::Backend for AppBackend {
    fn call(&self, token: &str, tool_name: &str, arguments: serde_json::Value) -> server::Reply {
        self.run(token, tool_name, arguments, None)
    }

    /// A resource is its read tool's call, under that tool's policy (lock
    /// mode, disabled modules, pause, MCP off) and logged as `resource:…`.
    fn read_resource(&self, token: &str, uri: &str) -> server::Reply {
        match resources::parse(uri) {
            Some((template, arguments)) => self.run(token, template.tool, arguments, Some(template.audit_name())),
            None if self.authorized(token) => server::Reply::UnknownResource,
            None => server::Reply::Unauthorized,
        }
    }

    fn direct_http(&self) -> bool {
        app_data(&self.app).is_ok_and(|dir| {
            let settings = settings::load(&dir);
            settings.enabled && settings.direct_http
        })
    }

    fn authorized(&self, token: &str) -> bool {
        let db = self.app.state::<crate::db::Db>();
        let Ok(conn) = db.0.lock() else { return false };
        clients::authenticate(&conn, token).ok().flatten().is_some()
    }

    fn mcp(&self, token: &str, message: &str) -> Option<String> {
        protocol::Session::new(agent::AgentBackend(DirectHttp { app: self, token })).handle_line(message)
    }
}

impl AppBackend {
    /// Auth → policy → approval → the tool → audit. `audit_name` replaces
    /// the tool's name in the activity log.
    fn run(
        &self,
        token: &str,
        tool_name: &str,
        arguments: serde_json::Value,
        audit_name: Option<String>,
    ) -> server::Reply {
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
                let name = audit_name.as_deref().unwrap_or(tool.name);
                audit::record(&conn, &client.id, name, &arguments, outcome, message, started.elapsed().as_millis());
                clients::touch(&conn, &client.id);
            }
        };
        let deny = |message: &str| {
            audit(audit::Outcome::Denied, Some(message));
            Reply::Denied { message: message.into() }
        };
        if !settings.enabled {
            return deny("DevsPro's MCP server is turned off; the user can turn it on in DevsPro → MCP Server");
        }
        if paths::paused_marker(&app_data).exists() {
            return deny("The user paused agent access to DevsPro (tray menu); ask them to resume it");
        }
        if unlocked {
            note_unlocked();
        }
        let lock = policy::LockState {
            locked: !unlocked,
            unlocked_since_start: UNLOCKED_SINCE_START.load(Ordering::Relaxed),
        };
        let run = || match with_caller(&client.id, || (tool.handler)(&self.app, arguments.clone())) {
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
        };
        match policy::decide(&settings, &client, &tool, &disabled, lock) {
            policy::Decision::Deny(message) => deny(&message),
            policy::Decision::Allow => run(),
            policy::Decision::NeedsApproval if client.always_allows(tool.name) => run(),
            policy::Decision::NeedsApproval => match self.ask(&client, &tool, &arguments, unlocked) {
                approval::Outcome::Allowed => run(),
                approval::Outcome::AlwaysAllowed => {
                    if let Ok(conn) = db.0.lock() {
                        let _ = clients::add_always_allow(&conn, &client.id, tool.name);
                    }
                    run()
                }
                approval::Outcome::Denied => deny("The user declined this call"),
                approval::Outcome::TimedOut => deny(&format!(
                    "The user didn't answer the approval request within {} seconds; ask them before trying again",
                    approval::TIMEOUT.as_secs()
                )),
            },
        }
    }
}

/// How a direct-HTTP client's session reaches the app: its scope from the
/// app's own database, calls and reads through `AppBackend`'s own path, so
/// the policy is the same one. Listing, grouping and routing are
/// `agent::AgentBackend`'s, shared with the bridge.
struct DirectHttp<'a> {
    app: &'a AppBackend,
    token: &'a str,
}

impl DirectHttp<'_> {
    fn scope(&self) -> Result<policy::Scope, String> {
        let dir = app_data(&self.app.app)?;
        let db = self.app.app.state::<crate::db::Db>();
        let conn = db.0.lock().map_err(|_| "DevsPro's database is unavailable".to_string())?;
        load_scope(&conn, &dir, self.token)?.ok_or_else(|| "this agent's access to DevsPro was revoked".to_string())
    }
}

impl agent::Link for DirectHttp<'_> {
    fn scope(&mut self) -> Result<policy::Scope, String> {
        DirectHttp::scope(self)
    }

    fn call(&mut self, tool: &str, arguments: serde_json::Value) -> protocol::CallOutcome {
        use server::Backend;
        self.app.call(self.token, tool, arguments).into_call_outcome()
    }

    fn read(&mut self, uri: &str, mime_type: &str) -> protocol::ResourceOutcome {
        use server::Backend;
        self.app.read_resource(self.token, uri).into_resource_outcome(mime_type)
    }
}

impl AppBackend {
    /// Puts the call in front of the user and waits for their answer.
    fn ask(
        &self,
        client: &clients::Client,
        tool: &registry::Tool,
        arguments: &serde_json::Value,
        unlocked: bool,
    ) -> approval::Outcome {
        let expires = chrono::Local::now() + chrono::Duration::from_std(approval::TIMEOUT).unwrap_or_default();
        let request = approval::ApprovalRequest {
            id: uuid::Uuid::new_v4().to_string(),
            client_id: client.id.clone(),
            client_name: client.name.clone(),
            tool: tool.name.to_string(),
            title: tool.title.to_string(),
            description: tool.description.to_string(),
            module: tool.module.to_string(),
            tier: tool.tier,
            arguments: audit::redact(arguments),
            expires_at: expires.to_rfc3339(),
        };
        if !main_window_in_front(&self.app) {
            let body = if unlocked {
                format!("{} wants to: {}. Open DevsPro to allow or deny it.", client.name, tool.title)
            } else {
                format!("{} is waiting for your approval. Unlock DevsPro to review it.", client.name)
            };
            notify_user(&self.app, "An AI agent needs your approval", &body);
        }
        let app = self.app.clone();
        self.app.state::<McpState>().approvals.ask(request, approval::TIMEOUT, || approval::emit_changed(&app))
    }
}

fn main_window_in_front(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
}

/// An OS notification. Best effort: some systems show none for an
/// unpackaged build.
fn notify_user(app: &AppHandle, title: &str, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title(title).body(body).show();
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
    if is_paused(app) {
        let _ = set_paused(app, false);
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
    tool_mode: Option<clients::ToolMode>,
) -> Result<clients::Client, String> {
    let dir = app_data(&app)?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::pair(
        &conn,
        &dir,
        &name,
        modules,
        tiers.unwrap_or_else(|| Tier::DEFAULT_GRANT.to_vec()),
        tool_mode.unwrap_or_default(),
    )
}

/// Grouped (about 16 tools with an `action`) or full (every tool on its own)
/// for this agent. Takes effect on its next request.
#[tauri::command(async)]
pub fn mcp_client_set_tool_mode(
    db: State<crate::db::Db>,
    id: String,
    mode: clients::ToolMode,
) -> Result<clients::Client, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::set_tool_mode(&conn, &id, mode)
}

/// "Enforce DevsPro first" for this agent: writes (or removes) DevsPro's rule
/// in the agent's own instructions file and, for Claude Code, the guard hook
/// (see `enforce`).
#[tauri::command(async)]
pub fn mcp_client_set_enforce(db: State<crate::db::Db>, id: String, enabled: bool) -> Result<clients::Client, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let client = clients::get(&conn, &id)?.ok_or_else(|| format!("no agent \"{id}\""))?;
    if enabled && !client.active() {
        return Err(format!("{} was revoked", client.name));
    }
    set_enforcement(&conn, &client, enabled)
}

fn set_enforcement(conn: &rusqlite::Connection, client: &clients::Client, on: bool) -> Result<clients::Client, String> {
    let agent = enforce::support(client.agent)?;
    // Another agent of the same kind that still enforces shares the rule block.
    let shared = clients::list(conn)?
        .iter()
        .any(|c| c.id != client.id && c.active() && c.enforce && c.agent == Some(agent));
    let exe = std::env::current_exe().map_err(|e| format!("could not find DevsPro's executable: {e}"))?;
    enforce::apply(&enforce::ConfigDirs::real()?, agent, &client.id, on, shared, &exe)?;
    clients::set_enforce(conn, &client.id, on)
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
    // What "Enforce DevsPro first" wrote into the agent's config goes with it.
    if let Some(client) = clients::get(&conn, &id)?.filter(|c| c.enforce) {
        if let Err(e) = set_enforcement(&conn, &client, false) {
            eprintln!("MCP: could not remove {}'s enforcement: {e}", client.id);
        }
    }
    clients::revoke(&conn, &dir, &id)?;
    drop(conn);
    // Its open connections go with it, rather than idling out.
    tools::sftp::close_sessions_of(&app, &id);
    Ok(())
}

#[tauri::command(async)]
pub fn mcp_audit_recent(db: State<crate::db::Db>, limit: Option<u32>) -> Result<Vec<audit::Entry>, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    audit::recent(&conn, limit.unwrap_or(100))
}

fn active_client(db: &State<crate::db::Db>, id: &str) -> Result<clients::Client, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::get(&conn, id)?
        .filter(clients::Client::active)
        .ok_or_else(|| format!("no paired agent \"{id}\""))
}

/// Where and how this client's server can be added: each agent's CLI or
/// config file, whether it's there, and the snippet for doing it by hand.
#[tauri::command(async)]
pub fn mcp_connect_targets(db: State<crate::db::Db>, id: String) -> Result<Vec<connect::Target>, String> {
    let client = active_client(&db, &id)?;
    connect::targets(&client.id)
}

/// Adds DevsPro's MCP server, as this client, to an agent's configuration.
#[tauri::command(async)]
pub fn mcp_connect(db: State<crate::db::Db>, id: String, agent: connect::Agent) -> Result<String, String> {
    let client = active_client(&db, &id)?;
    connect::connect(agent, &client.id)
}

#[derive(Debug, Serialize)]
pub struct DirectHttpConfig {
    pub url: String,
    pub token: String,
}

/// The URL and this agent's token for direct HTTP, for an agent that can't
/// start the bridge. The token is the agent's whole access, so only while
/// unlocked, only with direct HTTP on, and only when the user asks for it.
#[tauri::command]
pub async fn mcp_direct_http_config(
    app: AppHandle,
    db: State<'_, crate::db::Db>,
    id: String,
) -> Result<DirectHttpConfig, String> {
    require_unlocked(&db)?;
    let client = active_client(&db, &id)?;
    let dir = app_data(&app)?;
    let settings = settings::load(&dir);
    if !settings.enabled || !settings.direct_http {
        return Err("turn on direct HTTP in DevsPro → MCP Server → Advanced first".into());
    }
    let port = app.state::<McpState>().running.lock().await.as_ref().map(|h| h.port);
    let port = port.ok_or("DevsPro's MCP server isn't running")?;
    Ok(DirectHttpConfig { url: direct_http_url(port), token: clients::read_token(&dir, &client.id)? })
}

pub fn direct_http_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}{}", server::MCP_PATH)
}

/// Ask again before `tool` (or every tool, when None) for this agent.
#[tauri::command(async)]
pub fn mcp_client_forget_always_allow(
    db: State<crate::db::Db>,
    id: String,
    tool: Option<String>,
) -> Result<clients::Client, String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    clients::forget_always_allow(&conn, &id, tool.as_deref())
}

fn require_unlocked(db: &State<crate::db::Db>) -> Result<(), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    if crate::auth::is_unlocked(&conn) {
        Ok(())
    } else {
        Err("unlock DevsPro first".to_string())
    }
}

/// The calls waiting for approval. Only while unlocked: their arguments are
/// not for the lock screen (see `approval`).
#[tauri::command(async)]
pub fn mcp_approvals_pending(
    db: State<crate::db::Db>,
    state: State<McpState>,
) -> Result<Vec<approval::ApprovalRequest>, String> {
    require_unlocked(&db)?;
    Ok(state.approvals.list())
}

/// How many calls are waiting; all the lock screen may know.
#[tauri::command(async)]
pub fn mcp_approvals_count(state: State<McpState>) -> usize {
    state.approvals.count()
}

#[tauri::command(async)]
pub fn mcp_approval_answer(
    db: State<crate::db::Db>,
    state: State<McpState>,
    id: String,
    answer: approval::Answer,
) -> Result<(), String> {
    require_unlocked(&db)?;
    state.approvals.answer(&id, answer)
}

// ---------------------------------------------------------------------------
// Keeping DevsPro reachable: tray, pause, quit
// ---------------------------------------------------------------------------

/// Whether closing the window should keep DevsPro running in the tray so
/// agents can reach it: whenever MCP is on.
pub fn keeps_running(app: &AppHandle) -> bool {
    app_data(app).is_ok_and(|dir| settings::load(&dir).enabled)
}

const TRAY_NOTICE_SETTING: &str = "mcp_tray_notice_shown";

/// After the window was hidden to the tray because of MCP: says so, once.
pub fn on_hidden_to_tray(app: &AppHandle) {
    let db = app.state::<crate::db::Db>();
    let Ok(conn) = db.0.lock() else { return };
    if crate::modules::settings::get(&conn, TRAY_NOTICE_SETTING).is_some() {
        return;
    }
    let _ = conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, 'true') ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [TRAY_NOTICE_SETTING],
    );
    drop(conn);
    notify_user(
        app,
        "DevsPro is still running",
        "It stays in the tray so AI agents can use it. Quit from the tray icon to close it.",
    );
}

pub fn is_paused(app: &AppHandle) -> bool {
    app_data(app).is_ok_and(|dir| paths::paused_marker(&dir).exists())
}

/// Blocks agents (calls are refused, and the bridge won't start DevsPro) or
/// lets them back in. Opening DevsPro yourself also lifts a block.
pub fn set_paused(app: &AppHandle, paused: bool) -> Result<(), String> {
    let dir = app_data(app)?;
    let marker = paths::paused_marker(&dir);
    if paused {
        std::fs::create_dir_all(paths::mcp_dir(&dir)).map_err(|e| e.to_string())?;
        std::fs::write(&marker, "").map_err(|e| e.to_string())?;
    } else if marker.exists() {
        std::fs::remove_file(&marker).map_err(|e| e.to_string())?;
    }
    crate::tray::set_pause_checked(app, paused);
    let _ = app.emit(STATUS_EVENT, ());
    Ok(())
}

/// Sent when MCP's status changes outside the MCP page (pause from the tray).
pub const STATUS_EVENT: &str = "mcp://status-changed";

/// Sent to the main window to ask how to quit (see `request_quit`).
pub const CONFIRM_QUIT_EVENT: &str = "mcp://confirm-quit";

/// Agents that made a call this recently make Quit ask first.
const RECENT_AGENT_MINUTES: i64 = 10;

fn agent_recently_active(app: &AppHandle) -> bool {
    let db = app.state::<crate::db::Db>();
    let Ok(conn) = db.0.lock() else { return false };
    let since = chrono::Local::now() - chrono::Duration::minutes(RECENT_AGENT_MINUTES);
    clients::list(&conn).unwrap_or_default().iter().any(|c| {
        c.last_used_at
            .as_deref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .is_some_and(|t| t >= since)
    })
}

/// Quit from the tray. When agents are using DevsPro, the window comes up
/// and asks whether to let them start it again; otherwise it just quits.
pub fn request_quit(app: &AppHandle) {
    if keeps_running(app) && agent_recently_active(app) {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.show();
            let _ = window.set_focus();
            if window.emit(CONFIRM_QUIT_EVENT, ()).is_ok() {
                return;
            }
        }
    }
    app.exit(0);
}

/// The answer to the quit question. `block_agents`: don't let agents start
/// DevsPro until the user opens it themselves.
#[tauri::command(async)]
pub fn mcp_quit(app: AppHandle, block_agents: bool) -> Result<(), String> {
    if block_agents {
        set_paused(&app, true)?;
    }
    app.exit(0);
    Ok(())
}

#[tauri::command(async)]
pub fn mcp_set_paused(app: AppHandle, paused: bool) -> Result<(), String> {
    set_paused(&app, paused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_caller_is_set_only_during_a_call_even_if_it_panics() {
        assert_eq!(current_caller(), None);
        assert_eq!(with_caller("codex", current_caller), Some("codex".to_string()));
        assert_eq!(current_caller(), None);
        let _ = std::panic::catch_unwind(|| with_caller("codex", || panic!("tool crashed")));
        assert_eq!(current_caller(), None);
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
