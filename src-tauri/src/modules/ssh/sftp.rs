//! SFTP file browser over an `ssh2` session.
//!
//! Sessions are held in managed state keyed by an id the frontend passes on
//! every call, so one open connection serves a whole browsing session rather
//! than reconnecting per directory. Transfers stream in fixed chunks: a
//! download of a multi-gigabyte log must not be buffered whole in memory just
//! to be written straight back out to disk.

use serde::Serialize;
use ssh2::{Session, Sftp};
use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::session::trust_host;
use super::SshState;

pub struct SftpSession {
    session: Session,
    sftp: Sftp,
}

/// One open connection: the session behind its own lock, so a slow or dead
/// connection holds up only its own calls, never another host's, and how
/// healthy it last looked.
pub struct SftpConn {
    inner: Mutex<SftpSession>,
    health: Health,
    /// When someone last used it — any call, never the keepalives — for the
    /// idle timeout (`idle.rs`), and the host's name to say so with.
    activity: Arc<super::idle::Activity>,
    name: String,
}

/// When the connection last answered, and why it was given up on.
struct Health {
    last_ok: Mutex<Instant>,
    dropped: Mutex<Option<String>>,
}

impl Health {
    fn new() -> Self {
        Health { last_ok: Mutex::new(Instant::now()), dropped: Mutex::new(None) }
    }
    fn touch(&self) {
        if let Ok(mut t) = self.last_ok.lock() {
            *t = Instant::now();
        }
    }
    fn idle_for(&self) -> Duration {
        self.last_ok.lock().map(|t| t.elapsed()).unwrap_or_default()
    }
    fn dropped(&self) -> Option<String> {
        self.dropped.lock().ok().and_then(|d| d.clone())
    }
    fn drop_with(&self, reason: String) {
        if let Ok(mut d) = self.dropped.lock() {
            *d = Some(reason);
        }
    }
}

pub type SftpMap = Mutex<HashMap<String, Arc<SftpConn>>>;

/// Calls on a connection that was found dead fail at once with this prefix
/// and the reason, instead of each waiting out the I/O timeout.
pub const DROPPED_PREFIX: &str = "SFTP_DROPPED:";

/// Emitted when a connection stops answering: `{ session, reason }`.
pub const DROPPED_EVENT: &str = "sftp:dropped";

#[derive(Debug, Clone, Serialize)]
pub struct SftpDropped {
    pub session: String,
    pub reason: String,
}

/// How often the watcher looks at a connection.
const WATCH_EVERY: Duration = Duration::from_secs(10);
/// Quiet for this long, the watcher sends a request: it keeps routers and
/// firewalls from dropping an idle connection (a keepalive), and proves the
/// server still answers.
const KEEPALIVE_AFTER: Duration = Duration::from_secs(30);
/// Unanswered requests in a row before the connection counts as lost.
const MISSES_ALLOWED: u32 = 2;

/// Why a keepalive failed, in words for the user.
fn drop_reason(e: &ssh2::Error) -> String {
    // LIBSSH2_ERROR_TIMEOUT: nothing came back within the I/O timeout.
    // Anything else — a socket error, a closed channel — means the other end
    // went away; libssh2's own words ("Unable to send SYMLINK/READLINK
    // command") would only puzzle.
    if matches!(e.code(), ssh2::ErrorCode::Session(-9)) {
        "The server stopped responding.".to_string()
    } else {
        "The server closed the connection.".to_string()
    }
}

/// Watches one connection for as long as it is open: a keepalive whenever it
/// has been quiet for `KEEPALIVE_AFTER`, and when those go unanswered, the
/// connection is marked dropped and the frontend told. A connection busy with
/// a call (a transfer) is skipped: traffic is already flowing, and a dead link
/// fails that call on its own.
fn watch(app: AppHandle, id: String) {
    std::thread::spawn(move || {
        let mut misses = 0;
        loop {
            std::thread::sleep(WATCH_EVERY);
            let conn = {
                let state = app.state::<SshState>();
                let Ok(map) = state.sftp.lock() else { return };
                match map.get(&id) {
                    Some(conn) => Arc::clone(conn),
                    None => return,
                }
            };
            if conn.health.dropped().is_some() {
                return;
            }
            if conn.health.idle_for() < KEEPALIVE_AFTER {
                misses = 0;
                continue;
            }
            let Ok(sess) = conn.inner.try_lock() else { continue };
            let answer = sess.sftp.realpath(Path::new("."));
            drop(sess);
            match answer {
                Ok(_) => {
                    conn.health.touch();
                    misses = 0;
                }
                Err(e) => {
                    misses += 1;
                    if misses >= MISSES_ALLOWED {
                        let reason = drop_reason(&e);
                        conn.health.drop_with(reason.clone());
                        let _ = app.emit(DROPPED_EVENT, SftpDropped { session: id.clone(), reason });
                        return;
                    }
                }
            }
        }
    });
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SftpEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix seconds; 0 when the server didn't report one.
    pub modified: u64,
    /// `rwx` bits as an octal string ("755"), as `chmod` would take it.
    pub permissions: String,
}

const CHUNK: usize = 64 * 1024;

/// How many bytes may pass between two progress events. Emitting every 64 KB
/// chunk would flood the webview on a fast link for no visible gain.
const PROGRESS_STEP: u64 = 256 * 1024;

/// One transfer's running total, emitted on `sftp:progress` so the UI can draw
/// a bar. `total` is measured up front by walking the tree, so a directory
/// copy shows one bar for the whole thing rather than resetting per file.
#[derive(Debug, Clone, Serialize)]
pub struct TransferProgress {
    pub id: String,
    pub done: u64,
    pub total: u64,
}

struct Progress<'a> {
    app: Option<(&'a AppHandle, String)>,
    done: u64,
    total: u64,
    last_emit: u64,
}

impl<'a> Progress<'a> {
    fn new(app: Option<(&'a AppHandle, String)>, total: u64) -> Self {
        let p = Progress { app, done: 0, total, last_emit: 0 };
        p.emit();
        p
    }

    fn advance(&mut self, n: u64) {
        self.done += n;
        if self.done - self.last_emit >= PROGRESS_STEP {
            self.emit();
        }
    }

    fn emit(&self) {
        if let Some((app, id)) = &self.app {
            let _ = app.emit(
                "sftp:progress",
                TransferProgress { id: id.clone(), done: self.done, total: self.total },
            );
        }
    }

    fn finish(&mut self) {
        self.last_emit = self.done;
        self.emit();
    }
}

/// `dir` + `name`, without doubling the separator at the root.
pub fn join_remote(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir == "/" {
        format!("/{name}")
    } else {
        format!("{}/{name}", dir.trim_end_matches('/'))
    }
}

/// A child of a remote folder. Remote paths always use `/`: `Path::join`,
/// and ssh2's `readdir` which uses it, put a `\` in on Windows. ssh2 turns
/// it back into `/` on the wire, so transfers worked, but errors and a zip's
/// `skipped` list named paths like `/srv/app\logs`.
fn remote_child(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    PathBuf::from(join_remote(&dir.to_string_lossy(), &name.to_string_lossy()))
}

/// `readdir`, with each child's path rebuilt by `remote_child`.
fn read_remote_dir(sftp: &Sftp, dir: &Path) -> Result<Vec<(PathBuf, ssh2::FileStat)>, ssh2::Error> {
    Ok(sftp
        .readdir(dir)?
        .into_iter()
        .filter_map(|(path, stat)| Some((remote_child(dir, path.file_name()?), stat)))
        .collect())
}

pub fn entry_from_stat(dir: &str, name: &str, stat: &ssh2::FileStat) -> SftpEntry {
    SftpEntry {
        name: name.to_string(),
        path: join_remote(dir, name),
        is_dir: stat.is_dir(),
        size: stat.size.unwrap_or(0),
        modified: stat.mtime.unwrap_or(0),
        permissions: format!("{:o}", stat.perm.unwrap_or(0) & 0o777),
    }
}

fn err(e: ssh2::Error) -> String {
    e.message().to_string()
}

/// Runs a command on the SSH connection behind an SFTP session and returns
/// its stdout — for the status strip, which samples the remote host the same
/// way it samples the local one. Holds the session lock for the duration,
/// which is a few tens of milliseconds for a `/proc` read.
pub fn exec_on_session(state: &SshState, id: &str, script: &str) -> Result<String, String> {
    with_session(state, id, |s| {
        let mut channel = s.session.channel_session().map_err(err)?;
        channel.exec(script).map_err(err)?;
        let mut stdout = String::new();
        channel.read_to_string(&mut stdout).map_err(|e| e.to_string())?;
        let _ = channel.wait_close();
        Ok(stdout)
    })
}

/// Every connection still alive, and how long since it was last used.
pub fn activity(state: &SshState) -> Vec<(super::idle::IdleSession, Duration)> {
    let Ok(map) = state.sftp.lock() else { return Vec::new() };
    map.iter()
        .filter(|(_, conn)| conn.health.dropped().is_none())
        .map(|(id, conn)| {
            let session = super::idle::IdleSession { id: id.clone(), kind: "sftp", name: conn.name.clone() };
            (session, conn.activity.idle_for())
        })
        .collect()
}

/// Closes a connection left unused past the limit, the way a lost one is
/// closed: calls fail at once with `reason`, and its tab offers Reconnect.
pub fn end_idle(app: &AppHandle, state: &SshState, id: &str, reason: &str) {
    let conn = {
        let Ok(map) = state.sftp.lock() else { return };
        match map.get(id) {
            Some(conn) => Arc::clone(conn),
            None => return,
        }
    };
    conn.health.drop_with(reason.to_string());
    let _ = app.emit(DROPPED_EVENT, SftpDropped { session: id.to_string(), reason: reason.to_string() });
    std::thread::spawn(move || {
        if let Ok(s) = conn.inner.lock() {
            let _ = s.session.disconnect(None, "idle", None);
        }
    });
}

/// Stay connected: these connections count as just used.
pub fn touch(state: &SshState, ids: &[String]) {
    if let Ok(map) = state.sftp.lock() {
        for id in ids {
            if let Some(conn) = map.get(id) {
                conn.activity.touch();
            }
        }
    }
}

/// Runs `f` on one connection. The map is locked only to find it; the call
/// itself holds that connection's own lock. A connection already found dead
/// fails at once (`DROPPED_PREFIX`), and every success counts as activity, so
/// the watcher only pings a connection nobody is using.
fn with_session<T>(
    state: &SshState,
    id: &str,
    f: impl FnOnce(&SftpSession) -> Result<T, String>,
) -> Result<T, String> {
    let conn = {
        let map = state.sftp.lock().map_err(|e| e.to_string())?;
        Arc::clone(map.get(id).ok_or("SFTP session is not connected")?)
    };
    if let Some(reason) = conn.health.dropped() {
        return Err(format!("{DROPPED_PREFIX}{reason}"));
    }
    let sess = conn.inner.lock().map_err(|e| e.to_string())?;
    conn.activity.touch();
    let result = f(&sess);
    if result.is_ok() {
        conn.health.touch();
    }
    result
}

/// Opens a session and returns its id. An unknown host key fails with
/// `UNKNOWN_HOST:<fingerprint>` (see `session.rs`); a password host with no
/// password (typed or remembered) fails with `PASSWORD_REQUIRED`, and a
/// remembered one the server rejects with `SAVED_PASSWORD_REJECTED`. All are
/// prompts the UI turns into dialogs and then retries.
#[tauri::command(async)]
pub fn sftp_connect(
    app: AppHandle,
    db: State<crate::db::Db>,
    state: State<SshState>,
    host_id: String,
    password: Option<String>,
    passphrase: Option<String>,
    remember: Option<bool>,
) -> Result<String, String> {
    let host = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        super::hosts::find(&conn, &host_id)?
    };
    let session = super::passwords::connect_host(&app, &db, &host, password, passphrase, remember.unwrap_or(false))?;
    let sftp = session.sftp().map_err(|e| format!("could not start SFTP: {}", e.message()))?;
    let id = uuid::Uuid::new_v4().to_string();
    let conn = SftpConn {
        inner: Mutex::new(SftpSession { session, sftp }),
        health: Health::new(),
        activity: super::idle::Activity::new(),
        name: host.name.clone(),
    };
    state.sftp.lock().map_err(|e| e.to_string())?.insert(id.clone(), Arc::new(conn));
    watch(app, id.clone());
    Ok(id)
}

#[tauri::command(async)]
pub fn sftp_trust_host(db: State<crate::db::Db>, host_id: String) -> Result<String, String> {
    let host = {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        super::hosts::find(&conn, &host_id)?
    };
    trust_host(&host)
}

#[tauri::command(async)]
pub fn sftp_disconnect(state: State<SshState>, session: String) -> Result<(), String> {
    let removed = state.sftp.lock().map_err(|e| e.to_string())?.remove(&session);
    // Off the caller's thread: saying goodbye to a server that stopped
    // answering would otherwise wait out the I/O timeout.
    if let Some(conn) = removed {
        std::thread::spawn(move || {
            if let Ok(s) = conn.inner.lock() {
                let _ = s.session.disconnect(None, "closed", None);
            }
        });
    }
    Ok(())
}

#[tauri::command(async)]
pub fn sftp_home(state: State<SshState>, session: String) -> Result<String, String> {
    with_session(&state, &session, |s| {
        let home = s.sftp.realpath(Path::new(".")).map_err(err)?;
        Ok(home.to_string_lossy().into_owned())
    })
}

#[tauri::command(async)]
pub fn sftp_list(state: State<SshState>, session: String, path: String) -> Result<Vec<SftpEntry>, String> {
    with_session(&state, &session, |s| {
        let entries = s
            .sftp
            .readdir(Path::new(&path))
            .map_err(|e| format!("could not list {path}: {}", e.message()))?;
        let mut out: Vec<SftpEntry> = entries
            .iter()
            .filter_map(|(p, stat)| {
                let name = p.file_name()?.to_str()?;
                Some(entry_from_stat(&path, name, stat))
            })
            .collect();
        out.sort_by(|a, b| (!a.is_dir, a.name.to_lowercase()).cmp(&(!b.is_dir, b.name.to_lowercase())));
        Ok(out)
    })
}

#[tauri::command(async)]
pub fn sftp_mkdir(state: State<SshState>, session: String, path: String) -> Result<(), String> {
    with_session(&state, &session, |s| {
        s.sftp
            .mkdir(Path::new(&path), 0o755)
            .map_err(|e| format!("could not create {path}: {}", e.message()))
    })
}

#[tauri::command(async)]
pub fn sftp_rename(state: State<SshState>, session: String, from: String, to: String) -> Result<(), String> {
    with_session(&state, &session, |s| {
        s.sftp
            .rename(Path::new(&from), Path::new(&to), None)
            .map_err(|e| format!("could not rename {from}: {}", e.message()))
    })
}

/// The few remote file operations a recursive delete needs, so the walk can be
/// tested without a server.
trait RemoteTree {
    /// Children of a folder with whether each is a real folder (a symlink to
    /// one is not: it must be unlinked, never followed).
    fn children(&self, dir: &Path) -> Result<Vec<(PathBuf, bool)>, String>;
    /// Asked again right before entering a folder: the listing can be stale
    /// by then, and a folder swapped for a symlink must not be walked into.
    fn is_real_dir(&self, path: &Path) -> Result<bool, String>;
    fn unlink(&self, path: &Path) -> Result<(), String>;
    fn rmdir(&self, dir: &Path) -> Result<(), String>;
}

impl RemoteTree for Sftp {
    fn children(&self, dir: &Path) -> Result<Vec<(PathBuf, bool)>, String> {
        let list = read_remote_dir(self, dir)
            .map_err(|e| format!("could not list {}: {}", dir.display(), e.message()))?;
        Ok(list.into_iter().map(|(path, stat)| (path, stat.is_dir())).collect())
    }
    fn is_real_dir(&self, path: &Path) -> Result<bool, String> {
        let stat = self
            .lstat(path)
            .map_err(|e| format!("could not stat {}: {}", path.display(), e.message()))?;
        Ok(stat.is_dir())
    }
    fn unlink(&self, path: &Path) -> Result<(), String> {
        Sftp::unlink(self, path).map_err(|e| format!("could not delete {}: {}", path.display(), e.message()))
    }
    fn rmdir(&self, dir: &Path) -> Result<(), String> {
        Sftp::rmdir(self, dir).map_err(|e| format!("could not remove directory {}: {}", dir.display(), e.message()))
    }
}

/// Deeper than any real project tree; past it the walk stops rather than
/// trusting a server that keeps producing folders.
const MAX_DELETE_DEPTH: usize = 256;

/// Deletes a folder and everything under it. SFTP's `rmdir` refuses a folder
/// that has anything in it, so the contents go first. Symlinks are unlinked,
/// never followed — including a folder that turns into one between the
/// listing and the walk, which narrows that race to the instant between the
/// re-check and the next listing (SFTP has no way to list a folder by handle).
fn remove_tree(fs: &impl RemoteTree, dir: &Path) -> Result<(), String> {
    remove_tree_at(fs, dir, 0)
}

fn remove_tree_at(fs: &impl RemoteTree, dir: &Path, depth: usize) -> Result<(), String> {
    if depth > MAX_DELETE_DEPTH {
        return Err(format!("{} is nested too deeply to delete from here", dir.display()));
    }
    for (child, is_dir) in fs.children(dir)? {
        if matches!(child.file_name().and_then(|n| n.to_str()), Some("." | "..")) {
            continue;
        }
        if is_dir && fs.is_real_dir(&child)? {
            remove_tree_at(fs, &child, depth + 1)?;
        } else {
            fs.unlink(&child)?;
        }
    }
    fs.rmdir(dir)
}

/// Removes a file, or a folder: with `recursive`, everything in it too (the
/// Terminal's file browser asks for that, after saying so); without it, only
/// an empty one, which the SFTP module's own prompts promise. The caller
/// confirms first; there is no trash over SFTP.
#[tauri::command(async)]
pub fn sftp_delete(
    state: State<SshState>,
    session: String,
    path: String,
    recursive: Option<bool>,
) -> Result<(), String> {
    with_session(&state, &session, |s| {
        let target = Path::new(&path);
        let stat = s.sftp.lstat(target).map_err(|e| format!("could not stat {path}: {}", e.message()))?;
        if !stat.is_dir() {
            RemoteTree::unlink(&s.sftp, target)
        } else if recursive.unwrap_or(false) {
            remove_tree(&s.sftp, target)
        } else {
            s.sftp
                .rmdir(target)
                .map_err(|e| format!("could not remove directory {path} (is it empty?): {}", e.message()))
        }
    })
}

/* ---------------------------------------------- copy and move on the server -- */

/// Why a copy or move from `from` to `to` (both on the server) can't happen,
/// checked before anything is touched: a relative path, the root itself, the
/// entry onto itself, or a folder into its own subtree — which would copy
/// forever or orphan the folder.
pub fn check_server_move(from: &str, to: &str) -> Result<(), String> {
    let trim = |p: &str| -> String {
        let t = p.trim_end_matches('/');
        if t.is_empty() {
            "/".to_string()
        } else {
            t.to_string()
        }
    };
    let (from, to) = (trim(from), trim(to));
    if !from.starts_with('/') || !to.starts_with('/') {
        return Err("both paths must be absolute".to_string());
    }
    if from == "/" {
        return Err("the root folder can't be copied or moved".to_string());
    }
    if from == to {
        return Err(format!("{from} is already there"));
    }
    if to.starts_with(&format!("{from}/")) {
        return Err(format!("{from} can't go inside itself"));
    }
    Ok(())
}

/// A string as one POSIX shell word: `'it'\''s'`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The exit status and error output of a command run on the server, or an
/// error when no command can be run there at all (an SFTP-only account).
fn exec_status(sess: &SftpSession, script: &str) -> Result<(i32, String), String> {
    let mut channel = sess.session.channel_session().map_err(err)?;
    channel.exec(script).map_err(err)?;
    let mut out = String::new();
    let _ = channel.read_to_string(&mut out);
    let mut stderr = String::new();
    let _ = channel.stderr().read_to_string(&mut stderr);
    let _ = channel.wait_close();
    let status = channel.exit_status().map_err(err)?;
    let message = if stderr.trim().is_empty() { out } else { stderr };
    Ok((status, message.trim().to_string()))
}

/// Deeper than any real tree; past it a copy stops rather than trusting a
/// server that keeps producing folders.
const MAX_COPY_DEPTH: usize = 256;

/// Copies a file or folder through this connection: read here, written back.
/// For servers that won't run `cp` (an SFTP-only account). Symlinks are
/// recreated, never followed; modes are kept.
fn copy_tree(sftp: &Sftp, from: &Path, to: &Path, depth: usize) -> Result<(), String> {
    if depth > MAX_COPY_DEPTH {
        return Err(format!("{} is nested too deeply to copy from here", from.display()));
    }
    let shown = from.display();
    let stat = sftp.lstat(from).map_err(|e| format!("could not stat {shown}: {}", e.message()))?;
    let mode = stat.perm.unwrap_or(0o644) & 0o7777;
    if stat.file_type().is_symlink() {
        let target = sftp.readlink(from).map_err(|e| format!("could not read link {shown}: {}", e.message()))?;
        return sftp
            .symlink(&target, to)
            .map_err(|e| format!("could not create link {}: {}", to.display(), e.message()));
    }
    if stat.is_dir() {
        sftp.mkdir(to, (mode & 0o777) as i32)
            .map_err(|e| format!("could not create {}: {}", to.display(), e.message()))?;
        let children = read_remote_dir(sftp, from).map_err(|e| format!("could not list {shown}: {}", e.message()))?;
        for (child, _) in children {
            let Some(name) = child.file_name() else { continue };
            if name == "." || name == ".." {
                continue;
            }
            copy_tree(sftp, &child, &remote_child(to, name), depth + 1)?;
        }
        return Ok(());
    }
    let mut src = sftp.open(from).map_err(|e| format!("could not open {shown}: {}", e.message()))?;
    let mut dst = sftp
        .open_mode(
            to,
            ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE | ssh2::OpenFlags::EXCLUSIVE,
            mode as i32,
            ssh2::OpenType::File,
        )
        .map_err(|e| format!("could not create {}: {}", to.display(), e.message()))?;
    std::io::copy(&mut src, &mut dst).map_err(|e| format!("could not copy {shown}: {e}"))?;
    Ok(())
}

/// Clears the way for a replace: whatever is at `to` goes, folder and all.
/// Without `replace`, something already there is an error — the dialog asks
/// first; this only guards against a race.
fn clear_target(sess: &SftpSession, to: &str, replace: bool) -> Result<(), String> {
    let target = Path::new(to);
    let Ok(stat) = sess.sftp.lstat(target) else { return Ok(()) };
    if !replace {
        return Err(format!("{to} already exists"));
    }
    if stat.is_dir() {
        remove_tree(&sess.sftp, target)
    } else {
        RemoteTree::unlink(&sess.sftp, target)
    }
}

/// Copies a file or folder to another place on the same server: `cp -a` on
/// the server when it will run commands (fast: nothing crosses the network),
/// else through this connection. `replace` first removes what is at `to`.
#[tauri::command(async)]
pub fn sftp_copy(state: State<SshState>, session: String, from: String, to: String, replace: bool) -> Result<(), String> {
    check_server_move(&from, &to)?;
    with_session(&state, &session, |s| {
        clear_target(s, &to, replace)?;
        let script = format!("cp -a -- {} {}", shell_quote(&from), shell_quote(&to));
        match exec_status(s, &script) {
            Ok((0, _)) => Ok(()),
            // 126/127: no usable `cp` (or no shell) — copy it ourselves.
            Ok((126 | 127, _)) | Err(_) => copy_tree(&s.sftp, Path::new(&from), Path::new(&to), 0),
            Ok((_, message)) => Err(if message.is_empty() { format!("could not copy {from}") } else { message }),
        }
    })
}

/// Moves a file or folder to another place on the same server: a rename, or
/// where that can't cross (another disk) `mv` on the server, else a copy
/// followed by removing the original. `replace` first removes what is at `to`.
#[tauri::command(async)]
pub fn sftp_move(state: State<SshState>, session: String, from: String, to: String, replace: bool) -> Result<(), String> {
    check_server_move(&from, &to)?;
    with_session(&state, &session, |s| {
        clear_target(s, &to, replace)?;
        let rename_error = match s.sftp.rename(Path::new(&from), Path::new(&to), None) {
            Ok(()) => return Ok(()),
            Err(e) => e.message().to_string(),
        };
        let script = format!("mv -- {} {}", shell_quote(&from), shell_quote(&to));
        match exec_status(s, &script) {
            Ok((0, _)) => Ok(()),
            Ok((126 | 127, _)) | Err(_) => {
                copy_tree(&s.sftp, Path::new(&from), Path::new(&to), 0)?;
                let source = Path::new(&from);
                let is_dir = s.sftp.lstat(source).map(|st| st.is_dir()).unwrap_or(false);
                let removed = if is_dir { remove_tree(&s.sftp, source) } else { RemoteTree::unlink(&s.sftp, source) };
                removed.map_err(|e| format!("copied to {to}, but the original couldn't be removed: {e}"))
            }
            Ok((_, message)) => Err(if message.is_empty() { format!("could not move {from}: {rename_error}") } else { message }),
        }
    })
}

/// Same ceiling as the local file manager's editor. Generous, because logs
/// and reports are what people open beside a shell; the webview copes with
/// tens of megabytes of text, so the limit guards memory, not comfort.
const MAX_EDITABLE_BYTES: u64 = 64 * 1024 * 1024;

/// A remote text file's contents, for the in-app editor.
#[tauri::command(async)]
pub fn sftp_read_file(state: State<SshState>, session: String, path: String) -> Result<String, String> {
    with_session(&state, &session, |s| {
        let target = Path::new(&path);
        let stat = s.sftp.stat(target).map_err(|e| format!("could not stat {path}: {}", e.message()))?;
        if stat.is_dir() {
            return Err(format!("{path} is a directory"));
        }
        let size = stat.size.unwrap_or(0);
        if size > MAX_EDITABLE_BYTES {
            return Err(format!(
                "{path} is {} KB — too large to open in the editor (limit {} KB)",
                size / 1024,
                MAX_EDITABLE_BYTES / 1024
            ));
        }
        let mut file = s.sftp.open(target).map_err(|e| format!("could not open {path}: {}", e.message()))?;
        let mut bytes = Vec::with_capacity(size as usize);
        file.read_to_end(&mut bytes).map_err(|e| format!("could not read {path}: {e}"))?;
        String::from_utf8(bytes).map_err(|_| format!("{path} is not a text file"))
    })
}

/// Overwrites a remote file in place, so its mode and ownership survive.
#[tauri::command(async)]
pub fn sftp_write_file(state: State<SshState>, session: String, path: String, contents: String) -> Result<String, String> {
    with_session(&state, &session, |s| {
        let target = Path::new(&path);
        let mut file = s
            .sftp
            .open_mode(target, ssh2::OpenFlags::WRITE | ssh2::OpenFlags::TRUNCATE, 0o644, ssh2::OpenType::File)
            .map_err(|e| format!("could not open {path} for writing: {}", e.message()))?;
        file.write_all(contents.as_bytes()).map_err(|e| format!("could not write {path}: {e}"))?;
        file.flush().map_err(|e| format!("could not write {path}: {e}"))?;
        Ok(format!("Saved {path}"))
    })
}

/// Copies `reader` to `writer` in fixed chunks, calling `on_chunk` with each
/// chunk's size. Returns bytes copied.
fn stream_copy(
    mut reader: impl Read,
    mut writer: impl Write,
    mut on_chunk: impl FnMut(u64),
) -> std::io::Result<u64> {
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        total += n as u64;
        on_chunk(n as u64);
    }
    writer.flush()?;
    Ok(total)
}

/// Bytes under a remote path, so a directory copy can report one total.
fn remote_tree_size(s: &SftpSession, remote: &Path) -> Result<u64, String> {
    let stat = s
        .sftp
        .stat(remote)
        .map_err(|e| format!("could not stat {}: {}", remote.display(), e.message()))?;
    if !stat.is_dir() {
        return Ok(stat.size.unwrap_or(0));
    }
    let children = read_remote_dir(&s.sftp, remote)
        .map_err(|e| format!("could not list {}: {}", remote.display(), e.message()))?;
    let mut total = 0u64;
    for (child, _) in children {
        total += remote_tree_size(s, &child)?;
    }
    Ok(total)
}

fn local_tree_size(local: &Path) -> Result<u64, String> {
    let meta = std::fs::metadata(local).map_err(|e| format!("could not read {}: {e}", local.display()))?;
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    let read = std::fs::read_dir(local).map_err(|e| format!("could not list {}: {e}", local.display()))?;
    let mut total = 0u64;
    for entry in read.filter_map(|r| r.ok()) {
        total += local_tree_size(&entry.path())?;
    }
    Ok(total)
}

fn download_file(s: &SftpSession, remote: &Path, local: &Path, progress: &mut Progress) -> Result<u64, String> {
    let src = s
        .sftp
        .open(remote)
        .map_err(|e| format!("could not open {}: {}", remote.display(), e.message()))?;
    let dst = std::fs::File::create(local).map_err(|e| format!("could not create {}: {e}", local.display()))?;
    stream_copy(src, std::io::BufWriter::new(dst), |n| progress.advance(n))
        .map_err(|e| format!("download failed: {e}"))
}

/// A file, or a directory and everything under it. Symlinks are followed,
/// so a link to a folder arrives as a real copy of that folder.
fn download_tree(s: &SftpSession, remote: &Path, local: &Path, progress: &mut Progress) -> Result<u64, String> {
    let stat = s
        .sftp
        .stat(remote)
        .map_err(|e| format!("could not stat {}: {}", remote.display(), e.message()))?;
    if !stat.is_dir() {
        return download_file(s, remote, local, progress);
    }
    std::fs::create_dir_all(local).map_err(|e| format!("could not create {}: {e}", local.display()))?;
    let children = read_remote_dir(&s.sftp, remote)
        .map_err(|e| format!("could not list {}: {}", remote.display(), e.message()))?;
    let mut total = 0u64;
    for (child, _) in children {
        let Some(name) = child.file_name() else { continue };
        total += download_tree(s, &child, &local.join(name), progress)?;
    }
    Ok(total)
}

fn upload_file(s: &SftpSession, local: &Path, remote: &Path, progress: &mut Progress) -> Result<u64, String> {
    let src = std::fs::File::open(local).map_err(|e| format!("could not open {}: {e}", local.display()))?;
    let dst = s
        .sftp
        .create(remote)
        .map_err(|e| format!("could not create {}: {}", remote.display(), e.message()))?;
    stream_copy(std::io::BufReader::new(src), dst, |n| progress.advance(n))
        .map_err(|e| format!("upload failed: {e}"))
}

fn upload_tree(s: &SftpSession, local: &Path, remote: &Path, progress: &mut Progress) -> Result<u64, String> {
    let meta = std::fs::metadata(local).map_err(|e| format!("could not read {}: {e}", local.display()))?;
    if !meta.is_dir() {
        return upload_file(s, local, remote, progress);
    }
    // An existing remote directory is fine — we merge into it, like `cp -r`.
    if s.sftp.stat(remote).is_err() {
        s.sftp
            .mkdir(remote, 0o755)
            .map_err(|e| format!("could not create {}: {}", remote.display(), e.message()))?;
    }
    let read = std::fs::read_dir(local).map_err(|e| format!("could not list {}: {e}", local.display()))?;
    let mut total = 0u64;
    for entry in read.filter_map(|r| r.ok()) {
        let name = entry.file_name();
        total += upload_tree(s, &entry.path(), &remote_child(remote, &name), progress)?;
    }
    Ok(total)
}

/// Copies a remote file or directory tree to `local`. Returns bytes copied.
/// With a `transfer` id, progress is emitted on `sftp:progress` as it goes.
#[tauri::command(async)]
pub fn sftp_download(
    app: AppHandle,
    state: State<SshState>,
    session: String,
    remote: String,
    local: String,
    transfer: Option<String>,
) -> Result<u64, String> {
    with_session(&state, &session, |s| {
        let (remote, local) = (Path::new(&remote), Path::new(&local));
        let total = remote_tree_size(s, remote)?;
        let mut progress = Progress::new(transfer.map(|id| (&app, id)), total);
        let n = download_tree(s, remote, local, &mut progress)?;
        progress.finish();
        Ok(n)
    })
}

/// Copies a local file or directory tree to `remote`. Returns bytes copied.
/// With a `transfer` id, progress is emitted on `sftp:progress` as it goes.
#[tauri::command(async)]
pub fn sftp_upload(
    app: AppHandle,
    state: State<SshState>,
    session: String,
    local: String,
    remote: String,
    transfer: Option<String>,
) -> Result<u64, String> {
    with_session(&state, &session, |s| {
        let (local, remote) = (Path::new(&local), Path::new(&remote));
        let total = local_tree_size(local)?;
        let mut progress = Progress::new(transfer.map(|id| (&app, id)), total);
        let n = upload_tree(s, local, remote, &mut progress)?;
        progress.finish();
        Ok(n)
    })
}

/// Copies a local file into the server's `/tmp`, or the home folder where
/// there is none, keeping its name; returns the remote path. For a screenshot
/// pasted into a remote terminal (see `paste.rs`), on a server other people
/// may log in to: the copy is readable by its owner alone, and nothing
/// already there is replaced, so a link planted under the name goes nowhere.
#[tauri::command(async)]
pub fn sftp_upload_temp(state: State<SshState>, session: String, local: String) -> Result<String, String> {
    let local = Path::new(&local);
    let name = local
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{} is not a file", local.display()))?;
    with_session(&state, &session, |s| {
        let mut failure = String::new();
        for dir in [Some("/tmp".to_string()), None] {
            let dir = match dir {
                Some(dir) => dir,
                None => s.sftp.realpath(Path::new(".")).map_err(err)?.to_string_lossy().into_owned(),
            };
            let target = join_remote(&dir, name);
            let flags = ssh2::OpenFlags::WRITE | ssh2::OpenFlags::CREATE | ssh2::OpenFlags::EXCLUSIVE;
            match s.sftp.open_mode(Path::new(&target), flags, 0o600, ssh2::OpenType::File) {
                Ok(dst) => {
                    let src = std::fs::File::open(local).map_err(|e| format!("could not open {}: {e}", local.display()))?;
                    stream_copy(std::io::BufReader::new(src), dst, |_| ()).map_err(|e| format!("upload failed: {e}"))?;
                    return Ok(target);
                }
                Err(e) => failure = format!("could not create {target}: {}", e.message()),
            }
        }
        Err(failure)
    })
}

/// What a zip download produced: bytes packed, and each file or folder left
/// out because the server wouldn't hand it over, as "path: why".
#[derive(Debug, Clone, Serialize)]
pub struct ZipSummary {
    pub bytes: u64,
    pub skipped: Vec<String>,
}

fn archive_err(e: impl std::fmt::Display) -> String {
    format!("could not write the archive: {e}")
}

/// Adds one file to the archive from `reader`. The outer `Err` is the archive
/// failing, which ends the download. The inner one is the source failing part
/// way: the half-written entry is taken out again, so the archive only ever
/// holds whole files, and the caller notes it and moves on.
fn zip_file<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    name: &str,
    mut reader: impl Read,
    options: SimpleFileOptions,
    mut on_chunk: impl FnMut(u64),
) -> Result<Result<u64, String>, String> {
    zip.start_file(name, options).map_err(archive_err)?;
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return Ok(Ok(total)),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                zip.abort_file().map_err(archive_err)?;
                return Ok(Err(e.to_string()));
            }
        };
        zip.write_all(&buf[..n]).map_err(archive_err)?;
        total += n as u64;
        on_chunk(n as u64);
    }
}

/// A remote file, or a folder and everything under it, into the archive as
/// `name`. Symlinks are followed, as `download_tree` does. Whatever the
/// server refuses goes into `skipped` and the rest carries on.
fn zip_tree<W: Write + Seek>(
    s: &SftpSession,
    zip: &mut ZipWriter<W>,
    remote: &Path,
    name: &str,
    progress: &mut Progress,
    skipped: &mut Vec<String>,
) -> Result<u64, String> {
    let mut skip = |why: String| skipped.push(format!("{}: {why}", remote.display()));
    let stat = match s.sftp.stat(remote) {
        Ok(stat) => stat,
        Err(e) => {
            skip(e.message().to_string());
            return Ok(0);
        }
    };
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(stat.perm.unwrap_or(0o644) & 0o777);
    if !stat.is_dir() {
        let file = match s.sftp.open(remote) {
            Ok(file) => file,
            Err(e) => {
                skip(e.message().to_string());
                return Ok(0);
            }
        };
        // Past 4 GiB an entry needs zip64 headers, which have to be asked for
        // before the first byte is written.
        let options = options.large_file(stat.size.unwrap_or(0) >= u64::from(u32::MAX));
        return Ok(match zip_file(zip, name, file, options, |n| progress.advance(n))? {
            Ok(n) => n,
            Err(why) => {
                skip(why);
                0
            }
        });
    }
    let children = match read_remote_dir(&s.sftp, remote) {
        Ok(children) => children,
        Err(e) => {
            skip(e.message().to_string());
            return Ok(0);
        }
    };
    // Written even when empty, so an empty folder survives the round trip.
    zip.add_directory(name, options).map_err(archive_err)?;
    let mut total = 0u64;
    for (child, _) in children {
        let Some(child_name) = child.file_name() else { continue };
        let entry = format!("{name}/{}", child_name.to_string_lossy());
        total += zip_tree(s, zip, &child, &entry, progress, skipped)?;
    }
    Ok(total)
}

/// Packs remote files and folders into one zip archive at `local`, each at
/// the archive's top level under its own name. Something the server won't
/// read is left out and listed rather than failing the lot; only a failure
/// to write the archive itself does that, and then the partial file goes.
/// With a `transfer` id, progress is emitted on `sftp:progress` as it goes.
#[tauri::command(async)]
pub fn sftp_download_zip(
    app: AppHandle,
    state: State<SshState>,
    session: String,
    remotes: Vec<String>,
    local: String,
    transfer: Option<String>,
) -> Result<ZipSummary, String> {
    with_session(&state, &session, |s| {
        // Sized up front for one bar. Anything unreadable counts as nothing
        // here; the copy below is what reports it.
        let total = remotes
            .iter()
            .map(|r| remote_tree_size(s, Path::new(r)).unwrap_or(0))
            .sum();
        let mut progress = Progress::new(transfer.map(|id| (&app, id)), total);
        let file = std::fs::File::create(&local).map_err(|e| format!("could not create {local}: {e}"))?;
        let mut zip = ZipWriter::new(std::io::BufWriter::new(file));
        let mut skipped = Vec::new();
        let packed = (|| {
            let mut bytes = 0u64;
            for remote in &remotes {
                let path = Path::new(remote);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "root".into());
                bytes += zip_tree(s, &mut zip, path, &name, &mut progress, &mut skipped)?;
            }
            zip.finish().map_err(archive_err)?.into_inner().map_err(|e| archive_err(e.error()))?;
            Ok::<u64, String>(bytes)
        })();
        let bytes = packed.inspect_err(|_| {
            let _ = std::fs::remove_file(&local);
        })?;
        progress.finish();
        Ok(ZipSummary { bytes, skipped })
    })
}

/// Where a remote file is parked for an external editor: under the user's
/// cache dir, keyed by session so two hosts' `/etc/nginx/nginx.conf` don't
/// collide. The remote path is kept whole so the editor's tab shows a
/// recognisable name and the file's real extension.
#[cfg(not(windows))]
pub fn edit_cache_path(cache_root: &Path, session: &str, remote: &str) -> PathBuf {
    cache_root
        .join("devspro")
        .join("sftp-edit")
        .join(session)
        .join(remote.trim_start_matches('/'))
}

/// On Windows the remote path is rebuilt one segment at a time, so it gets
/// native separators, and each segment is made a legal Windows file name: a
/// Linux name may hold `:` `*` `?` `"` `<` `>` `|` or end in a dot or space,
/// none of which NTFS will create. `.` and `..` are dropped so a remote path
/// can't climb out of the cache.
#[cfg(windows)]
pub fn edit_cache_path(cache_root: &Path, session: &str, remote: &str) -> PathBuf {
    let mut path = cache_root.join("devspro").join("sftp-edit").join(session);
    for segment in remote.split('/').filter(|s| !s.is_empty() && *s != "." && *s != "..") {
        let clean: String = segment
            .chars()
            .map(|c| if matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\\') || c < ' ' { '_' } else { c })
            .collect();
        let clean = clean.trim_end_matches(['.', ' ']);
        path.push(if clean.is_empty() { "_" } else { clean });
    }
    path
}

/// `~/Library/Caches`, macOS's per-user cache location.
#[cfg(target_os = "macos")]
pub(super) fn cache_root() -> Result<PathBuf, String> {
    Ok(super::home_dir()?.join("Library").join("Caches"))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn cache_root() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Ok(dir);
    }
    Ok(super::home_dir()?.join(".cache"))
}

/// `%LOCALAPPDATA%`, Windows' per-user cache location.
#[cfg(windows)]
pub(super) fn cache_root() -> Result<PathBuf, String> {
    match std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(dir) => Ok(dir),
        None => Ok(super::home_dir()?.join("AppData").join("Local")),
    }
}

/// Downloads a remote file to the edit cache and opens it in the user's
/// editor. Returns the local path, which the UI watches: every save there is
/// uploaded straight back.
#[tauri::command(async)]
pub fn sftp_open_in_editor(
    state: State<SshState>,
    session: String,
    path: String,
    command: String,
) -> Result<String, String> {
    let local = edit_cache_path(&cache_root()?, &session, &path);
    with_session(&state, &session, |s| {
        let stat = s.sftp.stat(Path::new(&path)).map_err(|e| format!("could not stat {path}: {}", e.message()))?;
        if stat.is_dir() {
            return Err(format!("{path} is a directory"));
        }
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
        let mut progress = Progress::new(None, stat.size.unwrap_or(0));
        download_file(s, Path::new(&path), &local, &mut progress)
    })?;
    crate::modules::file_manager::spawn_editor(&command, &local)?;
    Ok(local.to_string_lossy().into_owned())
}

/// Where an uploaded file lands: the picked file's name inside the current
/// remote directory.
#[allow(dead_code)]
pub fn upload_target(remote_dir: &str, local: &Path) -> Option<String> {
    let name = local.file_name()?.to_str()?;
    Some(join_remote(remote_dir, name))
}

#[cfg(test)]
mod tests {

    #[test]
    fn health_counts_quiet_time_and_remembers_why_it_dropped() {
        let h = Health::new();
        assert!(h.idle_for() < Duration::from_secs(1));
        assert!(h.dropped().is_none());
        h.drop_with("The server stopped responding.".to_string());
        assert_eq!(h.dropped().as_deref(), Some("The server stopped responding."));
    }

    #[test]
    fn a_timeout_reads_as_a_server_that_stopped_answering() {
        let timeout = ssh2::Error::new(ssh2::ErrorCode::Session(-9), "Timed out waiting on socket");
        assert_eq!(drop_reason(&timeout), "The server stopped responding.");
        let closed = ssh2::Error::new(ssh2::ErrorCode::Session(-13), "socket disconnect");
        assert_eq!(drop_reason(&closed), "The server closed the connection.");
    }

    #[test]
    fn server_moves_refuse_what_would_break() {
        assert!(check_server_move("/srv/a", "/var/www/a").is_ok());
        assert!(check_server_move("/srv/a/", "/srv/b").is_ok());
        assert!(check_server_move("/srv/a", "/srv/a").is_err());
        assert!(check_server_move("/srv/a", "/srv/a/").is_err());
        assert!(check_server_move("/srv/a", "/srv/a/b/a").is_err());
        assert!(check_server_move("/", "/x").is_err());
        assert!(check_server_move("srv/a", "/x").is_err());
        assert!(check_server_move("/srv/a", "x").is_err());
        // A sibling that merely shares a prefix is fine.
        assert!(check_server_move("/srv/a", "/srv/ab/a").is_ok());
    }

    #[test]
    fn shell_quote_makes_one_word() {
        assert_eq!(shell_quote("/srv/my site"), "'/srv/my site'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("$(rm -rf /)"), "'$(rm -rf /)'");
    }
    use super::*;

    /// In-memory folder tree: path -> is_dir, with the real server's rule that
    /// `rmdir` fails on a folder that still has children. Paths in `swapped`
    /// are listed as folders but are symlinks by the time they're re-checked.
    struct Fake(std::cell::RefCell<std::collections::BTreeMap<PathBuf, bool>>, Vec<PathBuf>);

    impl RemoteTree for Fake {
        fn children(&self, dir: &Path) -> Result<Vec<(PathBuf, bool)>, String> {
            let all = self.0.borrow();
            Ok(all.iter().filter(|(p, _)| p.parent() == Some(dir)).map(|(p, d)| (p.clone(), *d)).collect())
        }
        fn is_real_dir(&self, path: &Path) -> Result<bool, String> {
            Ok(!self.1.iter().any(|s| s == path) && self.0.borrow().get(path).copied().unwrap_or(false))
        }
        fn unlink(&self, path: &Path) -> Result<(), String> {
            self.0.borrow_mut().remove(path).map(|_| ()).ok_or_else(|| "missing".to_string())
        }
        fn rmdir(&self, dir: &Path) -> Result<(), String> {
            if self.0.borrow().keys().any(|p| p.parent() == Some(dir)) {
                return Err("directory not empty".into());
            }
            self.0.borrow_mut().remove(dir).map(|_| ()).ok_or_else(|| "missing".to_string())
        }
    }

    #[test]
    fn remove_tree_deletes_a_folder_with_contents_and_leaves_siblings() {
        let tree: std::collections::BTreeMap<PathBuf, bool> = [
            ("/site", true),
            ("/site/app", true),
            ("/site/app/main.js", false),
            ("/site/index.html", false),
            ("/other", true),
            ("/other/keep", false),
        ]
        .into_iter()
        .map(|(p, d)| (PathBuf::from(p), d))
        .collect();
        let fake = Fake(std::cell::RefCell::new(tree), Vec::new());
        remove_tree(&fake, Path::new("/site")).unwrap();
        let left: Vec<_> = fake.0.borrow().keys().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["/other", "/other/keep"]);
    }

    #[test]
    fn a_folder_swapped_for_a_symlink_mid_delete_is_unlinked_not_walked() {
        // "/site/app" was a folder when listed; by the re-check it is a link,
        // standing for one to "/other" — whose contents must survive.
        let tree: std::collections::BTreeMap<PathBuf, bool> =
            [("/site", true), ("/site/app", true), ("/site/app/x", false), ("/other", true), ("/other/keep", false)]
                .into_iter()
                .map(|(p, d)| (PathBuf::from(p), d))
                .collect();
        let fake = Fake(std::cell::RefCell::new(tree), vec![PathBuf::from("/site/app")]);
        // The fake's unlink of a "folder" leaves its children orphaned; what
        // matters is that the walk never went into it.
        let _ = remove_tree(&fake, Path::new("/site"));
        let all = fake.0.borrow();
        assert!(!all.contains_key(Path::new("/site/app")), "the link itself is removed");
        assert!(all.contains_key(Path::new("/site/app/x")), "nothing behind the link was touched");
        assert!(all.contains_key(Path::new("/other/keep")));
    }

    #[test]
    fn remote_children_always_join_with_a_slash() {
        let child = remote_child(Path::new("/srv/app"), std::ffi::OsStr::new("logs"));
        assert_eq!(child.to_str(), Some("/srv/app/logs"));
        let grandchild = remote_child(&child, std::ffi::OsStr::new("today.log"));
        assert_eq!(grandchild.to_str(), Some("/srv/app/logs/today.log"));
        assert_eq!(remote_child(Path::new("/"), std::ffi::OsStr::new("etc")).to_str(), Some("/etc"));
        // What `Path::join` did on Windows, for contrast.
        if cfg!(windows) {
            assert_eq!(Path::new("/srv/app").join("logs").to_str(), Some(r"/srv/app\logs"));
        }
    }

    #[test]
    fn join_remote_handles_root_and_trailing_slashes() {
        assert_eq!(join_remote("/", "etc"), "/etc");
        assert_eq!(join_remote("", "etc"), "/etc");
        assert_eq!(join_remote("/home/me", "x"), "/home/me/x");
        assert_eq!(join_remote("/home/me/", "x"), "/home/me/x");
    }

    #[test]
    fn entry_from_stat_maps_fields_and_octal_permissions() {
        let stat = ssh2::FileStat {
            size: Some(1234),
            uid: None,
            gid: None,
            perm: Some(0o100644),
            atime: None,
            mtime: Some(1_700_000_000),
        };
        let e = entry_from_stat("/var/log", "syslog", &stat);
        assert_eq!(
            e,
            SftpEntry {
                name: "syslog".into(),
                path: "/var/log/syslog".into(),
                is_dir: false,
                size: 1234,
                modified: 1_700_000_000,
                permissions: "644".into(),
            }
        );
        let dir = ssh2::FileStat {
            size: None,
            uid: None,
            gid: None,
            perm: Some(0o40755),
            atime: None,
            mtime: None,
        };
        let d = entry_from_stat("/", "etc", &dir);
        assert!(d.is_dir);
        assert_eq!(d.permissions, "755");
        assert_eq!(d.size, 0);
        assert_eq!(d.modified, 0);
    }

    #[test]
    fn stream_copy_moves_every_byte_in_chunks() {
        let data: Vec<u8> = (0..(CHUNK * 3 + 17)).map(|i| (i % 251) as u8).collect();
        let mut out = Vec::new();
        let mut seen = 0u64;
        let n = stream_copy(&data[..], &mut out, |k| seen += k).unwrap();
        assert_eq!(n as usize, data.len());
        assert_eq!(seen as usize, data.len());
        assert_eq!(out, data);
    }

    /// Hands over `good` bytes, then fails the way a dropped connection does.
    struct FailsPartWay {
        good: usize,
    }

    impl Read for FailsPartWay {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.good == 0 {
                return Err(std::io::Error::other("connection lost"));
            }
            let n = self.good.min(buf.len());
            buf[..n].fill(b'x');
            self.good -= n;
            Ok(n)
        }
    }

    #[test]
    fn zip_file_leaves_out_a_file_whose_source_fails_and_keeps_going() {
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let mut seen = 0u64;

        let first = zip_file(&mut zip, "a.txt", &b"hello"[..], options, |n| seen += n).unwrap();
        assert_eq!(first, Ok(5));
        let broken = zip_file(&mut zip, "dir/b.bin", FailsPartWay { good: CHUNK * 2 }, options, |_| {}).unwrap();
        assert_eq!(broken, Err("connection lost".to_string()));
        let after = zip_file(&mut zip, "c.txt", &b"!"[..], options, |_| {}).unwrap();
        assert_eq!(after, Ok(1));
        assert_eq!(seen, 5);

        let mut archive = zip.finish_into_readable().unwrap();
        let mut names: Vec<&str> = archive.file_names().collect();
        names.sort();
        assert_eq!(names, ["a.txt", "c.txt"]);
        let mut text = String::new();
        archive.by_name("a.txt").unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "hello");
    }

    #[test]
    fn progress_without_an_app_counts_silently() {
        let mut p = Progress::new(None, 10);
        p.advance(4);
        p.advance(6);
        p.finish();
        assert_eq!((p.done, p.total, p.last_emit), (10, 10, 10));
    }

    #[test]
    fn local_tree_size_sums_every_file() {
        let dir = std::env::temp_dir().join(format!("devspro-sftp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("sub/b"), [0u8; 5]).unwrap();
        assert_eq!(local_tree_size(&dir).unwrap(), 15);
        assert_eq!(local_tree_size(&dir.join("a")).unwrap(), 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_cache_path_keeps_the_remote_layout_under_the_session() {
        let p = edit_cache_path(Path::new("/home/me/.cache"), "abc", "/etc/nginx/nginx.conf");
        assert_eq!(p, Path::new("/home/me/.cache/devspro/sftp-edit/abc/etc/nginx/nginx.conf"));
    }

    #[cfg(windows)]
    #[test]
    fn edit_cache_path_makes_every_segment_a_legal_windows_name() {
        let root = Path::new(r"C:\Users\me\AppData\Local");
        let p = edit_cache_path(root, "abc", "/srv/../logs/app:2024?.log");
        assert_eq!(p, root.join(r"devspro\sftp-edit\abc\srv\logs\app_2024_.log"));
        assert_eq!(edit_cache_path(root, "abc", "/tmp/trailing. "), root.join(r"devspro\sftp-edit\abc\tmp\trailing"));
    }

    #[test]
    fn upload_target_uses_the_local_file_name() {
        assert_eq!(
            upload_target("/srv", Path::new("/home/me/Downloads/app.tar.gz")).as_deref(),
            Some("/srv/app.tar.gz")
        );
    }
}
