//! The SFTP module, for agents. An agent opens its own connection with
//! `sftp_connect` and works through the id it gets back. The sessions the
//! user has open in DevsPro (SFTP tabs, the Terminal's file browser) live in
//! the same map, so every tool here only accepts ids that `sftp_connect` gave
//! the calling agent: an agent can neither use nor close a session of the
//! user's, or of another agent's.
//!
//! Agent sessions stay out of the user's way: the idle timeout's warning
//! never names them (`is_agent_session`); instead they close after
//! `AGENT_IDLE` without a call, or when their agent is revoked. Every call
//! also checks that the user still lets agents reach that server
//! (`ssh::check_remote`).
//!
//! Trusting a new host key is left out on purpose (`sftp_trust_host`): a
//! person verifies it, by connecting once in DevsPro.

use super::super::registry::{done, parse, to_value, Tier, Tool};
use super::ssh::{check_remote, explain_connect_error};
use crate::modules::mcp::current_caller;
use crate::modules::ssh::{sftp, stats};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// A session `sftp_connect` opened for an agent.
struct AgentSession {
    /// The paired client that opened it; no other may use it.
    owner: String,
    /// The saved host, to check on every call that agents may still use it.
    host_id: String,
    /// When the owner last started or finished a call on it.
    last_call: Instant,
    /// Calls on it still running: a long transfer is not idleness.
    busy: usize,
}

/// Session id -> its agent session, until `sftp_disconnect`, the idle sweep
/// or revoking the agent.
static AGENT_SESSIONS: Mutex<BTreeMap<String, AgentSession>> = Mutex::new(BTreeMap::new());

/// An agent session nobody has called for this long is closed.
const AGENT_IDLE: Duration = Duration::from_secs(10 * 60);
/// How often the sweep looks.
const SWEEP_EVERY: Duration = Duration::from_secs(30);

/// Whether `session` belongs to an agent rather than the user, so the idle
/// timeout leaves it alone (agent sessions have their own, `AGENT_IDLE`).
pub fn is_agent_session(session: &str) -> bool {
    AGENT_SESSIONS.lock().is_ok_and(|map| map.contains_key(session))
}

/// A call on an agent session, for as long as it runs.
struct InUse {
    session: String,
    host_id: String,
}

impl Drop for InUse {
    fn drop(&mut self) {
        if let Ok(mut map) = AGENT_SESSIONS.lock() {
            if let Some(s) = map.get_mut(&self.session) {
                s.busy = s.busy.saturating_sub(1);
                s.last_call = Instant::now();
            }
        }
    }
}

/// A session `caller` opened, and nothing else: an unknown id and another
/// agent's get the same answer, so ids are no use outside their agent.
fn claim_as(caller: Option<&str>, session: &str) -> Result<InUse, String> {
    let mut map = AGENT_SESSIONS.lock().map_err(|e| e.to_string())?;
    match map.get_mut(session) {
        Some(s) if Some(s.owner.as_str()) == caller => {
            s.busy += 1;
            s.last_call = Instant::now();
            Ok(InUse { session: session.to_string(), host_id: s.host_id.clone() })
        }
        _ => Err(format!(
            "{session} is not an SFTP session you opened: call sftp_connect first and use the session id it \
             returns (sessions the user or other agents opened are not available)"
        )),
    }
}

/// The calling agent's session, while the user still lets agents reach its
/// server. Kept for the length of the call.
fn agent_session(app: &AppHandle, session: &str) -> Result<InUse, String> {
    let in_use = claim_as(current_caller().as_deref(), session)?;
    check_remote(app, &in_use.host_id)?;
    Ok(in_use)
}

/// Takes out of the map the sessions idle past `AGENT_IDLE` at `now`.
fn take_idle(map: &mut BTreeMap<String, AgentSession>, now: Instant) -> Vec<String> {
    let idle: Vec<String> = map
        .iter()
        .filter(|(_, s)| s.busy == 0 && now.saturating_duration_since(s.last_call) >= AGENT_IDLE)
        .map(|(id, _)| id.clone())
        .collect();
    for id in &idle {
        map.remove(id);
    }
    idle
}

/// Takes out of the map every session `owner` opened.
fn take_owned_by(map: &mut BTreeMap<String, AgentSession>, owner: &str) -> Vec<String> {
    let owned: Vec<String> = map.iter().filter(|(_, s)| s.owner == owner).map(|(id, _)| id.clone()).collect();
    for id in &owned {
        map.remove(id);
    }
    owned
}

fn close(app: &AppHandle, sessions: Vec<String>) {
    for session in sessions {
        let _ = sftp::sftp_disconnect(app.state(), session);
    }
}

/// Closes every session `client_id` opened: it was revoked.
pub fn close_sessions_of(app: &AppHandle, client_id: &str) {
    let owned = match AGENT_SESSIONS.lock() {
        Ok(mut map) => take_owned_by(&mut map, client_id),
        Err(_) => return,
    };
    close(app, owned);
}

/// Starts, once, the thread that closes agent sessions left idle. The first
/// `sftp_connect` starts it, so an app where no agent uses SFTP runs none.
fn start_sweep(app: &AppHandle) {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let app = app.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(SWEEP_EVERY);
            let idle = match AGENT_SESSIONS.lock() {
                Ok(mut map) => take_idle(&mut map, Instant::now()),
                Err(_) => continue,
            };
            close(&app, idle);
        });
    });
}

/// Most of a file `sftp_read_file` returns, so one call can't fill the
/// agent's context. Bigger files are refused; download them instead.
const MAX_READ_BYTES: u64 = 256 * 1024;

/// A connection the watcher or the idle timeout gave up on fails every call
/// with `SFTP_DROPPED:<why>`; say what to do about it.
fn explain(e: String) -> String {
    match e.strip_prefix(sftp::DROPPED_PREFIX) {
        Some(reason) => format!(
            "this SFTP session is closed ({reason}). Call sftp_disconnect on it, then sftp_connect again."
        ),
        None => e,
    }
}

/// A local path for an upload or download: absolute, so it never depends on
/// DevsPro's working directory.
fn absolute(local: &str) -> Result<(), String> {
    if Path::new(local).is_absolute() {
        Ok(())
    } else {
        Err(format!("`local` must be an absolute path on this machine, got {local}"))
    }
}

/// Downloads never replace a local file or folder: the agent picks a new path.
fn fresh_local(local: &str) -> Result<(), String> {
    absolute(local)?;
    if Path::new(local).exists() {
        return Err(format!("{local} already exists; choose a path that doesn't, or ask the user to remove it"));
    }
    Ok(())
}

/// `/a/b/c` -> (`/a/b`, `c`); `/c` -> (`/`, `c`); `c` -> (`.`, `c`).
fn split_remote(path: &str) -> (String, String) {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) => ("/".to_string(), trimmed[1..].to_string()),
        Some(i) => (trimmed[..i].to_string(), trimmed[i + 1..].to_string()),
        None => (".".to_string(), trimmed.to_string()),
    }
}

/// `text` cut to at most `max` bytes, on a character boundary.
fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectArgs {
    host_id: String,
    password: Option<String>,
    passphrase: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionArgs {
    session: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    session: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Relocate {
    Rename,
    Move,
    Copy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelocateArgs {
    session: String,
    action: Relocate,
    from: String,
    to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteArgs {
    session: String,
    path: String,
    #[serde(default)]
    recursive: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DownloadArgs {
    session: String,
    remote: String,
    local: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DownloadZipArgs {
    session: String,
    remotes: Vec<String>,
    local: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadArgs {
    session: String,
    local: String,
    remote: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    session: String,
    path: String,
    contents: String,
}

fn session_schema() -> Value {
    json!({ "type": "string", "description": "The session id sftp_connect returned." })
}

fn remote_path_schema(what: &str) -> Value {
    json!({ "type": "string", "description": format!("{what} Absolute remote paths are safest; relative ones start at the remote home folder.") })
}

fn connect_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "host_id": { "type": "string", "description": "The saved host's id, from ssh_hosts_list." },
            "password": { "type": "string", "description": "Only for a password host with no remembered password: used for this connection, not stored." },
            "passphrase": { "type": "string", "description": "Passphrase of the host's own key, if it has one." }
        },
        "required": ["host_id"],
        "additionalProperties": false
    })
}

fn session_only() -> Value {
    json!({ "type": "object", "properties": { "session": session_schema() }, "required": ["session"], "additionalProperties": false })
}

fn path_only(what: &'static str) -> Value {
    json!({
        "type": "object",
        "properties": { "session": session_schema(), "path": remote_path_schema(what) },
        "required": ["session", "path"],
        "additionalProperties": false
    })
}

fn list_schema() -> Value {
    path_only("Remote folder to list.")
}

fn mkdir_schema() -> Value {
    path_only("Remote folder to create (its parent must exist).")
}

fn read_schema() -> Value {
    path_only("Remote text file to read.")
}

fn relocate_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "session": session_schema(),
            "action": { "type": "string", "enum": ["rename", "move", "copy"], "description": "`rename`: an SFTP rename. `move`: rename, or `mv` on the server where that can't cross disks. `copy`: a full copy of a file or folder (`cp -a` on the server when it allows)." },
            "from": remote_path_schema("Existing remote file or folder."),
            "to": remote_path_schema("New full remote path (not the folder to put it in).")
        },
        "required": ["session", "action", "from", "to"],
        "additionalProperties": false
    })
}

fn delete_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "session": session_schema(),
            "path": remote_path_schema("Remote file or folder to delete."),
            "recursive": { "type": "boolean", "description": "Delete a folder and everything in it. Without it only an empty folder is removed." }
        },
        "required": ["session", "path"],
        "additionalProperties": false
    })
}

fn local_schema(what: &str) -> Value {
    json!({ "type": "string", "description": format!("{what} Absolute path on this machine.") })
}

fn download_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "session": session_schema(),
            "remote": remote_path_schema("Remote file or folder to download."),
            "local": local_schema("Where to save it: the new file's or folder's own path, which must not exist yet.")
        },
        "required": ["session", "remote", "local"],
        "additionalProperties": false
    })
}

fn download_zip_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "session": session_schema(),
            "remotes": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "Remote files and folders to pack, each at the archive's top level under its own name." },
            "local": local_schema("The .zip file to create; it must not exist yet.")
        },
        "required": ["session", "remotes", "local"],
        "additionalProperties": false
    })
}

fn upload_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "session": session_schema(),
            "local": local_schema("Local file or folder to upload."),
            "remote": remote_path_schema("The uploaded file's or folder's own remote path. An existing remote file there is overwritten; an existing folder is merged into.")
        },
        "required": ["session", "local", "remote"],
        "additionalProperties": false
    })
}

fn write_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "session": session_schema(),
            "path": remote_path_schema("Existing remote file to overwrite."),
            "contents": { "type": "string", "description": "The file's complete new text." }
        },
        "required": ["session", "path", "contents"],
        "additionalProperties": false
    })
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "sftp_connect",
            title: "Open an SFTP session",
            description: "Connects to a saved SSH host (ssh_hosts_list) over SFTP and returns a session id for \
                          the other sftp_* tools, plus the remote home folder. Only hosts whose key DevsPro \
                          already trusts: for a new host the user must connect once in DevsPro first. A \
                          password host uses its remembered password unless you pass one. The session is the \
                          agent's own, separate from any the user has open; close it with sftp_disconnect \
                          when done. A session you make no call on for 10 minutes is closed for you: \
                          connect again after that. Refused for a server the user doesn't let agents use.",
            module: "sftp",
            tier: Tier::Read,
            input_schema: connect_schema,
            handler: |app, args| {
                let a: ConnectArgs = parse(args)?;
                let owner = current_caller().ok_or("no agent is making this call")?;
                check_remote(app, &a.host_id)?;
                // `remember` stays off: a password an agent passes is used once, never stored.
                let session = sftp::sftp_connect(
                    app.clone(),
                    app.state(),
                    app.state(),
                    a.host_id.clone(),
                    a.password,
                    a.passphrase,
                    Some(false),
                )
                .map_err(explain_connect_error)?;
                let record = AgentSession { owner, host_id: a.host_id, last_call: Instant::now(), busy: 0 };
                AGENT_SESSIONS.lock().map_err(|e| e.to_string())?.insert(session.clone(), record);
                start_sweep(app);
                let home = sftp::sftp_home(app.state(), session.clone()).ok();
                Ok(json!({ "session": session, "home": home }))
            },
        },
        Tool {
            name: "sftp_disconnect",
            title: "Close an SFTP session",
            description: "Closes an SFTP session sftp_connect opened. Also the way to clear a session that \
                          was dropped (lost connection or idle timeout) before connecting again.",
            module: "sftp",
            tier: Tier::Write,
            input_schema: session_only,
            handler: |app, args| {
                let a: SessionArgs = parse(args)?;
                // Closing is always allowed, even on a server the user has
                // since closed to agents.
                let _in_use = claim_as(current_caller().as_deref(), &a.session)?;
                sftp::sftp_disconnect(app.state(), a.session.clone())?;
                AGENT_SESSIONS.lock().map_err(|e| e.to_string())?.remove(&a.session);
                Ok(done("session closed"))
            },
        },
        Tool {
            name: "sftp_home",
            title: "Remote home folder",
            description: "The absolute path of the remote account's home folder, where relative paths start.",
            module: "sftp",
            tier: Tier::Read,
            input_schema: session_only,
            handler: |app, args| {
                let a: SessionArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                sftp::sftp_home(app.state(), a.session).map(Value::String).map_err(explain)
            },
        },
        Tool {
            name: "sftp_list",
            title: "List a remote folder",
            description: "Entries of a remote folder, folders first: name, full path, is_dir, size in bytes, \
                          modified (Unix seconds) and permissions (octal, e.g. \"755\").",
            module: "sftp",
            tier: Tier::Read,
            input_schema: list_schema,
            handler: |app, args| {
                let a: PathArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                sftp::sftp_list(app.state(), a.session, a.path).map_err(explain).and_then(to_value)
            },
        },
        Tool {
            name: "sftp_read_file",
            title: "Read a remote text file",
            description: "A remote UTF-8 text file's contents. Files over 256 KB are refused (use \
                          sftp_download and read the local copy); binary files fail.",
            module: "sftp",
            tier: Tier::Read,
            input_schema: read_schema,
            handler: |app, args| {
                let a: PathArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                // Sized first from the parent's listing, so a huge file isn't
                // pulled over the network only to be refused.
                let (dir, name) = split_remote(&a.path);
                let listed = sftp::sftp_list(app.state(), a.session.clone(), dir).map_err(explain)?;
                if let Some(entry) = listed.iter().find(|e| e.name == name && !e.is_dir) {
                    if entry.size > MAX_READ_BYTES {
                        return Err(format!(
                            "{} is {} KB, over the {} KB an agent can read in one call; download it with \
                             sftp_download instead",
                            a.path,
                            entry.size / 1024,
                            MAX_READ_BYTES / 1024
                        ));
                    }
                }
                let text = sftp::sftp_read_file(app.state(), a.session, a.path.clone()).map_err(explain)?;
                // A symlink lists with the link's own size; cut what came back anyway.
                let size = text.len();
                let kept = cut(&text, MAX_READ_BYTES as usize);
                Ok(json!({
                    "path": a.path,
                    "size": size,
                    "truncated": kept.len() < size,
                    "contents": kept,
                }))
            },
        },
        Tool {
            name: "sftp_mkdir",
            title: "Create a remote folder",
            description: "Creates one remote folder (mode 755). Its parent must already exist.",
            module: "sftp",
            tier: Tier::Write,
            input_schema: mkdir_schema,
            handler: |app, args| {
                let a: PathArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                sftp::sftp_mkdir(app.state(), a.session, a.path).map(|_| done("folder created")).map_err(explain)
            },
        },
        Tool {
            name: "sftp_relocate",
            title: "Rename, move or copy on the server",
            description: "Renames, moves or copies a remote file or folder to a new path on the same server. \
                          Never replaces what is already at `to`: delete it first with sftp_delete if that is \
                          what you want. (A few SFTP servers let a plain rename replace a file; OpenSSH \
                          does not.)",
            module: "sftp",
            tier: Tier::Write,
            input_schema: relocate_schema,
            handler: |app, args| {
                let a: RelocateArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                let (session, from, to) = (a.session, a.from, a.to);
                match a.action {
                    Relocate::Rename => sftp::sftp_rename(app.state(), session, from, to),
                    Relocate::Move => sftp::sftp_move(app.state(), session, from, to, false),
                    Relocate::Copy => sftp::sftp_copy(app.state(), session, from, to, false),
                }
                .map(|_| done("done"))
                .map_err(explain)
            },
        },
        Tool {
            name: "sftp_delete",
            title: "Delete a remote file or folder",
            description: "Deletes a remote file, an empty folder, or with recursive a folder and everything \
                          in it. Symlinks are removed, never followed. There is no trash over SFTP.",
            module: "sftp",
            tier: Tier::Destructive,
            input_schema: delete_schema,
            handler: |app, args| {
                let a: DeleteArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                sftp::sftp_delete(app.state(), a.session, a.path, Some(a.recursive))
                    .map(|_| done("deleted"))
                    .map_err(explain)
            },
        },
        Tool {
            name: "sftp_download",
            title: "Download a remote file or folder",
            description: "Copies a remote file, or a folder and everything in it, to a new local path. \
                          Refuses a local path that already exists. Returns the bytes copied.",
            module: "sftp",
            tier: Tier::Write,
            input_schema: download_schema,
            handler: |app, args| {
                let a: DownloadArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                fresh_local(&a.local)?;
                sftp::sftp_download(app.clone(), app.state(), a.session, a.remote, a.local.clone(), None)
                    .map(|bytes| json!({ "bytes": bytes, "local": a.local }))
                    .map_err(explain)
            },
        },
        Tool {
            name: "sftp_download_zip",
            title: "Download remote files as a zip",
            description: "Packs remote files and folders into one new local .zip archive. Anything the server \
                          won't hand over is left out and listed in `skipped`. Refuses a local path that \
                          already exists.",
            module: "sftp",
            tier: Tier::Write,
            input_schema: download_zip_schema,
            handler: |app, args| {
                let a: DownloadZipArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                if a.remotes.is_empty() {
                    return Err("remotes must name at least one remote path".to_string());
                }
                fresh_local(&a.local)?;
                sftp::sftp_download_zip(app.clone(), app.state(), a.session, a.remotes, a.local, None)
                    .map_err(explain)
                    .and_then(to_value)
            },
        },
        Tool {
            name: "sftp_upload",
            title: "Upload to the server",
            description: "Copies a local file, or a folder and everything in it, to a remote path. Overwrites \
                          a remote file already there and merges into an existing remote folder. Returns the \
                          bytes copied.",
            module: "sftp",
            tier: Tier::Exec,
            input_schema: upload_schema,
            handler: |app, args| {
                let a: UploadArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                absolute(&a.local)?;
                sftp::sftp_upload(app.clone(), app.state(), a.session, a.local, a.remote.clone(), None)
                    .map(|bytes| json!({ "bytes": bytes, "remote": a.remote }))
                    .map_err(explain)
            },
        },
        Tool {
            name: "sftp_write_file",
            title: "Overwrite a remote text file",
            description: "Replaces an existing remote file's contents with the text you give, keeping its \
                          mode and owner. The file must exist (to create one, use sftp_upload). Read it first \
                          with sftp_read_file: there is no undo.",
            module: "sftp",
            tier: Tier::Exec,
            input_schema: write_schema,
            handler: |app, args| {
                let a: WriteArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                sftp::sftp_write_file(app.state(), a.session, a.path, a.contents)
                    .map(|message| done(&message))
                    .map_err(explain)
            },
        },
        Tool {
            name: "sftp_host_stats",
            title: "Remote host stats",
            description: "A snapshot of the server behind an SFTP session: hostname, CPU counters, memory and \
                          swap, load, uptime, logged-in users, network byte counters and disk usage per mount \
                          (reads /proc and df; Linux servers). CPU and network are running totals: sample \
                          twice and subtract for a rate.",
            module: "sftp",
            tier: Tier::Read,
            input_schema: session_only,
            handler: |app, args| {
                let a: SessionArgs = parse(args)?;
                let _in_use = agent_session(app, &a.session)?;
                stats::term_host_stats(app.state(), Some(a.session)).map_err(explain).and_then(to_value)
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_split_into_folder_and_name() {
        assert_eq!(split_remote("/a/b/c"), ("/a/b".to_string(), "c".to_string()));
        assert_eq!(split_remote("/c"), ("/".to_string(), "c".to_string()));
        assert_eq!(split_remote("c"), (".".to_string(), "c".to_string()));
        assert_eq!(split_remote("/a/b/"), ("/a".to_string(), "b".to_string()));
    }

    #[test]
    fn cutting_keeps_whole_characters() {
        assert_eq!(cut("hello", 10), "hello");
        assert_eq!(cut("héllo", 2), "h");
        assert_eq!(cut("héllo", 3), "hé");
    }

    fn record(owner: &str, last_call: Instant) -> AgentSession {
        AgentSession { owner: owner.into(), host_id: "host".into(), last_call, busy: 0 }
    }

    #[test]
    fn an_agent_can_use_only_the_sessions_it_opened() {
        AGENT_SESSIONS.lock().unwrap().insert("own-test".into(), record("codex", Instant::now()));
        assert!(claim_as(Some("codex"), "own-test").is_ok());
        let other = claim_as(Some("claude"), "own-test").err().unwrap();
        let unknown = claim_as(Some("claude"), "no-such-session").err().unwrap();
        // Another agent's session reads exactly like one that doesn't exist.
        assert_eq!(other.replace("own-test", "X"), unknown.replace("no-such-session", "X"));
        assert!(claim_as(None, "own-test").is_err());
        assert!(is_agent_session("own-test"));
        assert!(!is_agent_session("a-user-session"));
        AGENT_SESSIONS.lock().unwrap().remove("own-test");
    }

    #[test]
    fn a_call_keeps_its_session_busy_until_it_ends() {
        let long_ago = Instant::now() - AGENT_IDLE * 2;
        AGENT_SESSIONS.lock().unwrap().insert("busy-test".into(), record("codex", long_ago));
        let in_use = claim_as(Some("codex"), "busy-test").unwrap();
        assert_eq!(AGENT_SESSIONS.lock().unwrap()["busy-test"].busy, 1);
        drop(in_use);
        let mut map = AGENT_SESSIONS.lock().unwrap();
        assert_eq!(map["busy-test"].busy, 0);
        assert!(map["busy-test"].last_call > long_ago);
        map.remove("busy-test");
    }

    #[test]
    fn sessions_idle_ten_minutes_are_taken_unless_a_call_is_running() {
        let now = Instant::now();
        let mut map = BTreeMap::new();
        map.insert("fresh".to_string(), record("a", now - Duration::from_secs(9 * 60)));
        map.insert("stale".to_string(), record("a", now - AGENT_IDLE));
        map.insert("working".to_string(), AgentSession { busy: 1, ..record("a", now - AGENT_IDLE * 3) });
        assert_eq!(take_idle(&mut map, now), vec!["stale".to_string()]);
        assert_eq!(map.keys().collect::<Vec<_>>(), ["fresh", "working"]);
    }

    #[test]
    fn revoking_an_agent_takes_its_sessions_only() {
        let now = Instant::now();
        let mut map = BTreeMap::new();
        map.insert("a1".to_string(), record("revoked", now));
        map.insert("a2".to_string(), record("revoked", now));
        map.insert("b1".to_string(), record("kept", now));
        assert_eq!(take_owned_by(&mut map, "revoked"), vec!["a1".to_string(), "a2".to_string()]);
        assert_eq!(map.keys().collect::<Vec<_>>(), ["b1"]);
    }
}
