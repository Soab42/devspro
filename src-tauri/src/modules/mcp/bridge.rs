//! `devspro --mcp-stdio --client <id>`: the process an agent starts for its
//! DevsPro MCP server. It speaks MCP (newline-delimited JSON-RPC) on
//! stdin/stdout and never starts Tauri — no window, no tray.
//!
//! - `initialize` / `server/discover` / `tools/list` / `prompts/*` /
//!   `resources/list` / `resources/templates/list` are answered here, from the
//!   catalogs and a read-only look at the database (which client this is,
//!   which modules the user switched off), so an agent that never calls a
//!   DevsPro tool never starts DevsPro.
//! - `tools/call` and `resources/read` make sure DevsPro is running —
//!   starting it in the background if needed, unless the user blocked that —
//!   and forward to the app's endpoint (`server.rs`), where the policy is
//!   enforced.
//!
//! stdout carries protocol messages only; diagnostics go to stderr, which
//! agents log. Verified on Windows: the GUI-subsystem release binary works
//! over an agent's pipes, UTF-8 included, without a console window.

use super::clients;
use super::paths;
use super::policy;
use super::prompts;
use super::protocol::{Backend, CallOutcome, ResourceOutcome, Session, INTERNAL_ERROR};
use super::registry;
use super::resources;
use super::server::Reply;
use super::settings;
use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a starting DevsPro gets to begin answering.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// Long enough for slow tools (an install, a backup); the agent can cancel sooner.
const CALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// Runs until stdin closes — the agent ending its session. Returns the
/// process exit code.
pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    let mut session = Session::new(BridgeBackend { client_id: client_arg(&args) });
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                eprintln!("devspro mcp: could not read stdin: {e}");
                return 1;
            }
        };
        if let Some(reply) = session.handle_line(&line) {
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                // The agent closed our stdout: nothing left to answer.
                return 0;
            }
        }
    }
    0
}

/// `--client <id>` or `--client=<id>`.
fn client_arg(args: &[String]) -> Option<String> {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--client" {
            return iter.next().cloned();
        }
        if let Some(id) = arg.strip_prefix("--client=") {
            return Some(id.to_string());
        }
    }
    None
}

struct BridgeBackend {
    client_id: Option<String>,
}

impl BridgeBackend {
    fn app_data(&self) -> Result<PathBuf, String> {
        paths::app_data_dir()
    }

    fn token(&self, app_data: &Path) -> Result<String, String> {
        let id = self.client_id.as_deref().ok_or(
            "this MCP server was started without --client <id>; copy the command from DevsPro → MCP Server",
        )?;
        clients::read_token(app_data, id)
    }

    /// Which client this is and what it may see.
    fn scope(&self) -> Result<policy::Scope, String> {
        let app_data = self.app_data()?;
        let token = self.token(&app_data)?;
        let conn = open_database(&app_data)?;
        super::load_scope(&conn, &app_data, &token)?.ok_or_else(|| REVOKED.to_string())
    }
}

const REVOKED: &str = "this agent's access to DevsPro was revoked or replaced; pair it again in DevsPro → MCP Server";

impl Backend for BridgeBackend {
    fn list_tools(&mut self) -> Result<Vec<Value>, String> {
        Ok(registry::visible_tools(&self.scope()?))
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> CallOutcome {
        if registry::find(name).is_none() {
            return CallOutcome::UnknownTool;
        }
        match self.forward(|port, token| super::http::call(port, token, name, arguments, CALL_TIMEOUT)) {
            Ok(reply) => reply.into_call_outcome(),
            Err(message) => CallOutcome::Failed(message),
        }
    }

    fn list_prompts(&mut self) -> Result<Vec<Value>, String> {
        Ok(prompts::list(&self.scope()?))
    }

    fn get_prompt(&mut self, name: &str, arguments: &Value) -> Result<Value, (i64, String)> {
        let scope = self.scope().map_err(|e| (INTERNAL_ERROR, e))?;
        prompts::get(&scope, name, arguments)
    }

    fn list_resource_templates(&mut self) -> Result<Vec<Value>, String> {
        Ok(resources::visible_templates(&self.scope()?))
    }

    fn read_resource(&mut self, uri: &str) -> ResourceOutcome {
        // A URI no template matches doesn't start DevsPro.
        let Some((template, _)) = resources::parse(uri) else {
            return ResourceOutcome::NotFound;
        };
        match self.forward(|port, token| super::http::resource(port, token, uri, CALL_TIMEOUT)) {
            Ok(reply) => reply.into_resource_outcome(template.mime_type),
            Err(message) => ResourceOutcome::Failed(message),
        }
    }
}

impl BridgeBackend {
    /// Sends one request to the app, starting it first if needed. An error is
    /// for the agent to read.
    fn forward(&self, send: impl FnOnce(u16, &str) -> std::io::Result<Reply>) -> Result<Reply, String> {
        let app_data = self.app_data()?;
        if !settings::load(&app_data).enabled {
            return Err("DevsPro's MCP server is turned off; the user can turn it on in DevsPro → MCP Server".into());
        }
        let token = self.token(&app_data)?;
        let port = ensure_running(&app_data)?;
        match send(port, &token) {
            Ok(reply) => Ok(reply),
            Err(e) => Err(format!(
                "DevsPro closed or stopped answering during the call ({e}), so it may or may not have completed. \
                 Check the current state with a list tool before retrying."
            )),
        }
    }
}

/// Read-only: the bridge never writes the app's database.
fn open_database(app_data: &Path) -> Result<rusqlite::Connection, String> {
    let file = paths::database_file(app_data);
    if !file.exists() {
        return Err("DevsPro hasn't been set up on this machine yet; open it once first".into());
    }
    let conn = rusqlite::Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("could not read DevsPro's database: {e}"))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    Ok(conn)
}

/// The port of the running app's endpoint, from `runtime.json`.
pub fn read_runtime_port(app_data: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(paths::runtime_file(app_data)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value["port"].as_u64().and_then(|p| u16::try_from(p).ok())
}

fn running_port(app_data: &Path) -> Option<u16> {
    read_runtime_port(app_data).filter(|&port| super::http::health(port, HEALTH_TIMEOUT))
}

fn ensure_running(app_data: &Path) -> Result<u16, String> {
    if let Some(port) = running_port(app_data) {
        return Ok(port);
    }
    if paths::paused_marker(app_data).exists() {
        return Err("The user closed DevsPro and blocked agents from starting it. Ask them to open DevsPro.".into());
    }
    launch_in_background()?;
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        std::thread::sleep(Duration::from_millis(300));
        if let Some(port) = running_port(app_data) {
            return Ok(port);
        }
    }
    Err(format!("DevsPro didn't start within {} seconds", START_TIMEOUT.as_secs()))
}

/// Starts this same executable as the app, to the tray, detached from the
/// agent so it keeps running when the agent's session (and this bridge) ends.
fn launch_in_background() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("could not find DevsPro's executable: {e}"))?;
    let mut command = std::process::Command::new(&exe);
    command
        .arg(super::BACKGROUND_FLAG)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // Agents may run their servers in a job object that is killed when the
        // agent exits; breaking away keeps DevsPro alive. A job that forbids
        // breaking away makes the spawn fail, so then try without.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        command.creation_flags(base | CREATE_BREAKAWAY_FROM_JOB);
        if command.spawn().is_ok() {
            return Ok(());
        }
        command.creation_flags(base);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own session, so the agent's terminal or process group ending
        // doesn't take DevsPro with it.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    command.spawn().map(|_| ()).map_err(|e| format!("could not start DevsPro: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn client_id_comes_from_either_form_of_the_flag() {
        assert_eq!(client_arg(&args(&["devspro", "--mcp-stdio", "--client", "codex"])), Some("codex".into()));
        assert_eq!(client_arg(&args(&["devspro", "--client=claude-code", "--mcp-stdio"])), Some("claude-code".into()));
        assert_eq!(client_arg(&args(&["devspro", "--mcp-stdio"])), None);
    }

    #[test]
    fn runtime_port_is_read_from_the_file() {
        let dir = std::env::temp_dir().join(format!("devspro-mcp-runtime-{}", std::process::id()));
        std::fs::create_dir_all(paths::mcp_dir(&dir)).unwrap();
        assert_eq!(read_runtime_port(&dir), None);
        std::fs::write(paths::runtime_file(&dir), r#"{"port":4320,"pid":1}"#).unwrap();
        assert_eq!(read_runtime_port(&dir), Some(4320));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_tools_are_not_forwarded() {
        let mut backend = BridgeBackend { client_id: None };
        assert_eq!(backend.call_tool("no_such_tool", Value::Null), CallOutcome::UnknownTool);
    }

    #[test]
    fn resource_uris_no_template_matches_are_not_forwarded() {
        let mut backend = BridgeBackend { client_id: None };
        assert_eq!(backend.read_resource("devspro://nope/1"), ResourceOutcome::NotFound);
        assert_eq!(backend.read_resource("file:///etc/passwd"), ResourceOutcome::NotFound);
    }

    #[test]
    fn listing_without_a_client_explains_how_to_fix_it() {
        let mut backend = BridgeBackend { client_id: None };
        let err = backend.list_tools().unwrap_err();
        assert!(err.contains("--client") || err.contains("data directory"), "{err}");
    }
}
