//! Terminal sessions: a child process (the user's shell, or the system `ssh`)
//! running inside a pseudo-terminal, with its output streamed to the webview
//! as events and keystrokes written back.
//!
//! The session id is chosen by the *frontend*, not generated here. Output is
//! emitted on `pty:output:<id>` as soon as the child starts, and a shell's
//! prompt arrives within milliseconds — sooner than a round trip to register
//! the listener if the id were only known once `pty_open` returned. Letting
//! the webview pick the id means it can subscribe first and never miss the
//! first bytes.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State, Window};

use super::hosts::SshHost;
use super::passwords::{Autofill, LoginAutofill};
use super::SshState;

pub struct PtyHandle {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    /// Label of the webview window whose terminal drives this session. When
    /// that window is destroyed the shell is killed with it; a popped-out
    /// terminal transfers ownership with `pty_adopt` so the main window can
    /// close (or its tab can) without taking the session down.
    owner: String,
    /// For an SSH terminal: the host's name and when it was last used (input
    /// or output), for the idle timeout (`idle.rs`). None for a local shell.
    remote: Option<(String, std::sync::Arc<super::idle::Activity>)>,
}

impl PtyHandle {
    /// Stops the session. On Unix that is every process the terminal started,
    /// not just the shell: killing only the shell leaves its background jobs
    /// (a dev server, a worker, an ssh) alive, and while they hold the pty the
    /// reader never sees EOF, so the session is never reaped.
    fn terminate(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.process_id() {
            session::terminate(pid, session::GRACE);
        }
        let _ = self.child.kill();
    }
}

/// Process-tree teardown for a terminal session (Unix).
#[cfg(unix)]
mod session {
    use std::time::Duration;

    /// How long processes get to handle SIGHUP/SIGTERM before SIGKILL.
    pub const GRACE: Duration = Duration::from_millis(1500);

    /// Pids of every process in session `sid`. The pty child is made a session
    /// leader by portable-pty, so its session is the whole terminal: jobs the
    /// shell starts get their own process groups but stay in the session.
    #[cfg(target_os = "linux")]
    pub fn members(sid: u32) -> Vec<u32> {
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        dir.flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .filter(|&pid| session_of(pid) == Some(sid))
            .collect()
    }

    /// macOS has no `/proc`: every pid comes from `proc_listallpids`, and each
    /// one's session from `getsid`, which macOS answers for any process. Only
    /// exact members of the session match, so nothing outside the terminal is
    /// ever signalled.
    #[cfg(target_os = "macos")]
    pub fn members(sid: u32) -> Vec<u32> {
        all_pids()
            .into_iter()
            .filter(|&pid| pid > 0)
            // SAFETY: getsid only reads the process table; a gone pid is -1.
            .filter(|&pid| unsafe { libc::getsid(pid as libc::pid_t) } == sid as libc::pid_t)
            .collect()
    }

    /// Every pid on the machine. The list is sized from a first call with no
    /// buffer, plus headroom for processes started in between.
    #[cfg(target_os = "macos")]
    fn all_pids() -> Vec<u32> {
        // SAFETY: a null buffer asks only for the count.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Vec::new();
        }
        let mut pids: Vec<libc::pid_t> = vec![0; count as usize + 64];
        let bytes = (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
        // SAFETY: the buffer holds `bytes` bytes of pid_t.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if n <= 0 {
            return Vec::new();
        }
        pids.truncate((n as usize).min(pids.len()));
        pids.into_iter().filter(|&p| p > 0).map(|p| p as u32).collect()
    }

    /// Neither `/proc` nor `proc_listallpids`: only the shell's own process
    /// group can be found.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn members(_sid: u32) -> Vec<u32> {
        Vec::new()
    }

    /// Field 6 of `/proc/<pid>/stat`. The command name (field 2) may contain
    /// spaces and parentheses, so parse after the last `)`.
    #[cfg(target_os = "linux")]
    fn session_of(pid: u32) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = &stat[stat.rfind(')')? + 1..];
        // rest: " S ppid pgrp session ..."
        rest.split_whitespace().nth(3)?.parse().ok()
    }

    fn signal(pids: &[u32], sig: libc::c_int) {
        for &pid in pids {
            // SAFETY: plain syscall on a pid we just read from /proc.
            unsafe { libc::kill(pid as libc::pid_t, sig) };
        }
    }

    /// Every process in the session, signalled and killed at once, in this
    /// thread.
    pub fn kill_now(sid: u32) {
        let mut pids = members(sid);
        if !pids.contains(&sid) {
            pids.push(sid);
        }
        signal(&pids, libc::SIGHUP);
        signal(&pids, libc::SIGTERM);
        signal(&pids, libc::SIGKILL);
    }

    /// Asks the session's processes to exit now, and kills whatever is still
    /// there after `grace` from a background thread so callers never block.
    pub fn terminate(sid: u32, grace: Duration) {
        let mut pids = members(sid);
        if !pids.contains(&sid) {
            pids.push(sid);
        }
        signal(&pids, libc::SIGHUP);
        signal(&pids, libc::SIGTERM);
        std::thread::spawn(move || {
            std::thread::sleep(grace);
            // Re-read: only what is still in the session, never a recycled pid.
            signal(&members(sid), libc::SIGKILL);
        });
    }
}

pub type PtyMap = Mutex<HashMap<String, PtyHandle>>;

/// `"local"` for the user's shell, `{ "shell": "<shell id>" }` for one
/// particular local shell (the side terminal's "new terminal with…"),
/// `{ "ssh": "<host id>" }` for a saved host, `{ "exec": { program, args, cwd } }`
/// for one program (an AI coding agent, an installer) run in the user's shell
/// environment. Both local forms follow the Terminal settings (see `shells.rs`).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum PtyCommand {
    Local(String),
    Shell { shell: String },
    Ssh { ssh: String },
    Exec { exec: ExecSpec },
}

#[derive(Debug, Deserialize)]
pub struct ExecSpec {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Working directory; the home directory when absent or not a directory.
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PtyExit {
    pub code: Option<u32>,
}

const READ_CHUNK: usize = 8192;

/// The argv for the system `ssh`. `-p` rather than `user@host:port` because
/// the colon form isn't an ssh syntax at all. `ServerAliveInterval` keeps NAT
/// tables from silently dropping an idle session. `-i` only when the host has
/// its own key; otherwise ssh's normal key/agent lookup applies, which is what
/// a user with a plain `~/.ssh/id_*` expects. Password prompts are ssh's own
/// and show up in the terminal; a remembered password is typed at the login
/// prompt by `LoginAutofill` (see `pty_open`).
pub fn ssh_args(host: &SshHost) -> Vec<String> {
    let mut args = vec![
        "-p".to_string(),
        host.port.to_string(),
        "-o".to_string(),
        "ServerAliveInterval=30".to_string(),
        // Three unanswered keepalives (90 s) and ssh gives up and exits, so a
        // dead connection shows as lost instead of a terminal that ignores
        // every key. Three is ssh's default; said here so it can't drift.
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
    ];
    if host.auth == "key" {
        if let Some(key) = host.key_path.as_deref().filter(|k| !k.trim().is_empty()) {
            args.push("-i".to_string());
            args.push(key.to_string());
        }
    }
    args.push(format!("{}@{}", host.username, host.host));
    args
}

/// The interactive shell to run for a local terminal: `$SHELL`, else a safe
/// default. Started as a login shell (`-l`) so the user's profile — PATH
/// additions, nvm, prompt — is loaded, the same as a fresh terminal window.
#[cfg_attr(windows, allow(dead_code))]
pub fn local_shell(shell_env: Option<&str>) -> (String, Vec<String>) {
    let shell = shell_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("/bin/sh")
        .to_string();
    (shell, vec!["-l".to_string()])
}

/// The interactive shell for a local terminal on Windows, where `$SHELL`
/// means nothing (or, under Git Bash, a POSIX path CreateProcess can't run).
/// PowerShell 7 when installed, else the Windows PowerShell every install
/// has, else `%ComSpec%`. PowerShell loads the user's profile by default, so
/// no login flag is needed; `-NoLogo` drops the copyright banner.
#[cfg(windows)]
pub fn windows_shell() -> (String, Vec<String>) {
    let no_logo = vec!["-NoLogo".to_string()];
    if let Some(pwsh) = crate::modules::tools::program("pwsh") {
        return (pwsh, no_logo);
    }
    let root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let powershell = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    if powershell.is_file() {
        return (powershell.to_string_lossy().into_owned(), no_logo);
    }
    let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string());
    (comspec, Vec::new())
}

/// The argv that runs `program args…` through the user's interactive login
/// shell, replacing it: `$SHELL -l -i -c 'exec "$0" "$@"' program args…`.
/// The shell exists only to load the profile — PATH additions from nvm, pyenv
/// and the like live in `.zshrc`/`.bashrc`, which a bare `-l` shell skips —
/// and `exec` hands the PTY straight to the program, so the exit code the
/// terminal reports is the program's own.
#[cfg_attr(windows, allow(dead_code))]
pub fn exec_via_shell(shell: &str, program: &str, args: &[String]) -> (String, Vec<String>) {
    let mut argv = vec![
        "-l".to_string(),
        "-i".to_string(),
        "-c".to_string(),
        r#"exec "$0" "$@""#.to_string(),
        program.to_string(),
    ];
    argv.extend(args.iter().cloned());
    (shell.to_string(), argv)
}

/// A requested working directory, or the home directory when it is missing
/// or no longer a directory.
pub fn exec_cwd(requested: Option<&str>, home: &std::path::Path) -> std::path::PathBuf {
    requested
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| home.to_path_buf())
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.max(1),
        cols: cols.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Spawns `cmd` in a fresh PTY. Returns the handle and a reader for the
/// output; the caller decides where the bytes go (an event stream in the app,
/// a buffer in tests).
pub fn spawn(cmd: CommandBuilder, cols: u16, rows: u16) -> Result<(PtyHandle, Box<dyn Read + Send>), String> {
    let pty = native_pty_system();
    let pair = pty.openpty(size(cols, rows)).map_err(|e| format!("failed to open pty: {e}"))?;
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("failed to start terminal process: {e}"))?;
    // The slave end must be closed in this process, or the reader never sees
    // EOF when the child exits (we'd still be holding the other end open).
    drop(pair.slave);
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("failed to read from pty: {e}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("failed to write to pty: {e}"))?;
    Ok((
        PtyHandle {
            master: pair.master,
            writer,
            child,
            owner: String::new(),
            remote: None,
        },
        reader,
    ))
}

fn valid_session_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err("invalid terminal session id".to_string())
    }
}

/// For a password host with a remembered password: the watcher that types it
/// at ssh's login prompt. Nothing for any other session.
fn login_autofill(app: &AppHandle, db: &State<crate::db::Db>, command: &PtyCommand) -> Option<LoginAutofill> {
    let PtyCommand::Ssh { ssh: host_id } = command else { return None };
    let host = {
        let conn = db.0.lock().ok()?;
        super::hosts::find(&conn, host_id).ok()?
    };
    if host.auth != "password" || !host.has_saved_password {
        return None;
    }
    let password = super::passwords::recall(app, db, &host.id).ok()??;
    Some(LoginAutofill::new(&host, password))
}

/// The process to start, and anything to tell the user first (a saved shell
/// or folder that couldn't be used — see `shells::resolve`).
fn build_command(
    db: &State<crate::db::Db>,
    command: PtyCommand,
    id: &str,
) -> Result<(CommandBuilder, Vec<String>), String> {
    let home = super::home_dir()?;
    let mut cwd = home.clone();
    let mut notices = Vec::new();
    let mut local = |requested: Option<&str>| -> Result<CommandBuilder, String> {
        let settings = {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            super::shells::TerminalSettings::read(&conn)
        };
        let launch = super::shells::resolve(&settings, requested, &home, &super::shells::System);
        cwd = launch.cwd;
        notices = launch.notices;
        let mut cmd = CommandBuilder::new(launch.program);
        cmd.args(launch.args);
        Ok(cmd)
    };
    let mut cmd = match command {
        PtyCommand::Local(tag) => {
            if tag != "local" {
                return Err(format!("unknown terminal command \"{tag}\""));
            }
            local(None)?
        }
        PtyCommand::Shell { shell } => local(Some(&shell))?,
        PtyCommand::Ssh { ssh: host_id } => {
            let host = {
                let conn = db.0.lock().map_err(|e| e.to_string())?;
                super::hosts::find(&conn, &host_id)?
            };
            let mut cmd = CommandBuilder::new(super::openssh_program("ssh"));
            // The session id rides along so its folder can be read in the
            // background (`remote_cwd.rs`); a server that won't take it
            // simply drops it.
            cmd.env(super::remote_cwd::TERM_MARKER_ENV, id);
            cmd.args(["-o".to_string(), format!("SendEnv={}", super::remote_cwd::TERM_MARKER_ENV)]);
            cmd.args(ssh_args(&host));
            cmd
        }
        PtyCommand::Exec { exec } => {
            let program = exec.program.trim();
            if program.is_empty() {
                return Err("nothing to run".to_string());
            }
            cwd = exec_cwd(exec.cwd.as_deref(), &home);
            if let Some(asked) = exec.cwd.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
                if cwd == home && std::path::Path::new(asked) != home {
                    notices.push(format!(
                        "The folder \"{asked}\" doesn't exist any more, so this started in your home folder."
                    ));
                }
            }
            #[cfg(not(windows))]
            let (shell, args) = {
                let (shell, _) = super::shells::ShellLookup::system_default(&super::shells::System);
                exec_via_shell(&shell, program, &exec.args)
            };
            // No shell wrapping on Windows: the argv runs as given through
            // ConPTY. An app started from Explorer already has the user's full
            // PATH, which is all the Unix profile shell is there to load. The
            // AI module hands over a resolved `.exe` path or `cmd.exe /d /c
            // call <shim.cmd> …`; a bare name is resolved through PATHEXT so
            // an npm `.cmd` shim is still named with its extension.
            #[cfg(windows)]
            let (shell, args) = {
                let given = std::path::Path::new(program);
                let program = if given.is_absolute() || given.is_file() {
                    program.to_string()
                } else {
                    crate::modules::tools::program(program).unwrap_or_else(|| program.to_string())
                };
                (program, exec.args.clone())
            };
            let mut cmd = CommandBuilder::new(shell);
            cmd.args(args);
            cmd
        }
    };
    cmd.cwd(&cwd);
    // xterm.js speaks xterm-256color; without this, programs fall back to
    // whatever TERM the app inherited (often nothing under a desktop launcher).
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    Ok((cmd, notices))
}

#[tauri::command(async)]
pub fn pty_open(
    app: AppHandle,
    window: Window,
    db: State<crate::db::Db>,
    state: State<SshState>,
    id: String,
    cols: u16,
    rows: u16,
    command: PtyCommand,
) -> Result<String, String> {
    valid_session_id(&id)?;
    {
        let map = state.pty.lock().map_err(|e| e.to_string())?;
        if map.contains_key(&id) {
            return Err("a terminal with this id is already open".to_string());
        }
    }
    let mut autofill = login_autofill(&app, &db, &command);
    let host_id = match &command {
        PtyCommand::Ssh { ssh } => Some(ssh.clone()),
        _ => None,
    };
    let (cmd, notices) = build_command(&db, command, &id)?;
    let (mut handle, mut reader) = spawn(cmd, cols, rows)?;
    // Said before any of the shell's own output: the frontend subscribes to
    // the output event before it calls `pty_open`.
    for notice in &notices {
        let _ = app.emit(&format!("pty:output:{id}"), STANDARD.encode(super::shells::notice_line(notice)));
    }
    handle.owner = window.label().to_string();
    let activity = host_id.as_ref().map(|_| super::idle::Activity::new());
    if let (Some(host_id), Some(activity)) = (host_id.as_deref(), activity.as_ref()) {
        let name = db
            .0
            .lock()
            .ok()
            .and_then(|conn| super::hosts::find(&conn, host_id).ok())
            .map(|h| h.name)
            .unwrap_or_else(|| "the server".to_string());
        handle.remote = Some((name, std::sync::Arc::clone(activity)));
    }
    #[cfg(windows)]
    let pid = handle.child.process_id();
    state.pty.lock().map_err(|e| e.to_string())?.insert(id.clone(), handle);

    // One reader thread per session. It ends when the child exits (EOF on the
    // master) or when `pty_close` kills the child, and it reaps the process so
    // the exit code can be reported.
    let output_event = format!("pty:output:{id}");
    let exit_event = format!("pty:exit:{id}");
    let thread_id = id.clone();
    let thread_id_pump = id.clone();
    let pump_app = app.clone();
    let pump = move || {
        let mut buf = [0u8; READ_CHUNK];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Some(activity) = activity.as_ref() {
                        activity.touch();
                    }
                    let _ = pump_app.emit(&output_event, STANDARD.encode(&buf[..n]));
                    if let Some(fill) = autofill.as_mut() {
                        match fill.feed(&buf[..n]) {
                            Autofill::Nothing => {}
                            // Straight into the session; the frontend never sees it.
                            Autofill::Type(text) => {
                                if let Ok(mut map) = pump_app.state::<SshState>().pty.lock() {
                                    if let Some(handle) = map.get_mut(&thread_id_pump) {
                                        let _ = handle.writer.write_all(text.as_bytes());
                                        let _ = handle.writer.flush();
                                    }
                                }
                            }
                            Autofill::Rejected => {
                                autofill = None;
                                if let (Some(id), Ok(conn)) = (host_id.as_deref(), pump_app.state::<crate::db::Db>().0.lock()) {
                                    let _ = super::passwords::forget(&conn, id);
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    #[cfg(not(windows))]
    std::thread::spawn(move || {
        let mut pump = pump;
        pump();
        let code = reap(&app, &thread_id);
        let _ = app.emit(&exit_event, PtyExit { code });
    });
    // ConPTY never reports EOF on its own: the output pipe stays open after
    // the child exits, until the pseudoconsole itself is closed. So a second
    // thread waits for the process instead, then drops the handle (closing
    // the pseudoconsole, which flushes the last output and ends the reader)
    // and reports the exit once the reader has delivered everything.
    #[cfg(windows)]
    {
        let reader = std::thread::spawn(pump);
        std::thread::spawn(move || {
            wait_for_exit(&app, &thread_id, pid);
            let code = reap(&app, &thread_id);
            let _ = reader.join();
            let _ = app.emit(&exit_event, PtyExit { code });
        });
    }

    Ok(id)
}

/// Takes the session out of the map and collects its exit code. Dropping the
/// handle here closes the master side.
fn reap(app: &AppHandle, id: &str) -> Option<u32> {
    app.state::<SshState>()
        .pty
        .lock()
        .ok()
        .and_then(|mut map| map.remove(id))
        .and_then(|mut handle| handle.child.wait().ok())
        .map(|status| status.exit_code())
}

/// Blocks until the session's process has exited, or its handle has left the
/// map (`kill_all`). Waits on the process itself when it can be opened, which
/// costs nothing while the terminal is in use; polls otherwise.
#[cfg(windows)]
fn wait_for_exit(app: &AppHandle, id: &str, pid: Option<u32>) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE};
    if let Some(pid) = pid {
        // SAFETY: plain FFI; a null handle is checked, a real one closed once.
        // The session's own handle keeps the process object alive, so the pid
        // cannot have been reused yet.
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if !process.is_null() {
            unsafe {
                WaitForSingleObject(process, INFINITE);
                CloseHandle(process);
            }
            return;
        }
    }
    loop {
        let running = app
            .state::<SshState>()
            .pty
            .lock()
            .ok()
            .and_then(|mut map| map.get_mut(id).map(|h| matches!(h.child.try_wait(), Ok(None))))
            .unwrap_or(false);
        if !running {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

#[tauri::command(async)]
pub fn pty_write(state: State<SshState>, id: String, data: String) -> Result<(), String> {
    let mut map = state.pty.lock().map_err(|e| e.to_string())?;
    let handle = map.get_mut(&id).ok_or("terminal is not open")?;
    if let Some((_, activity)) = handle.remote.as_ref() {
        activity.touch();
    }
    handle
        .writer
        .write_all(data.as_bytes())
        .map_err(|e| format!("write to terminal failed: {e}"))?;
    let _ = handle.writer.flush();
    Ok(())
}

#[tauri::command(async)]
pub fn pty_resize(state: State<SshState>, id: String, cols: u16, rows: u16) -> Result<(), String> {
    let map = state.pty.lock().map_err(|e| e.to_string())?;
    let handle = map.get(&id).ok_or("terminal is not open")?;
    handle
        .master
        .resize(size(cols, rows))
        .map_err(|e| format!("resize failed: {e}"))
}

/// Makes the calling window the owner of an already-running session. Used by
/// a popped-out terminal window: the session keeps running, only the window
/// whose destruction would kill it changes.
#[tauri::command(async)]
pub fn pty_adopt(window: Window, state: State<SshState>, id: String) -> Result<(), String> {
    let mut map = state.pty.lock().map_err(|e| e.to_string())?;
    let handle = map.get_mut(&id).ok_or("terminal is not open")?;
    handle.owner = window.label().to_string();
    Ok(())
}

/// The working directory of the session's shell, read from `/proc`. Only
/// meaningful for a local terminal — for an ssh session the child is the
/// local `ssh` client, whose cwd says nothing about the remote side (that
/// comes from the shell's OSC 7 reports instead). `None` when the process
/// has gone or `/proc` is unreadable.
#[tauri::command(async)]
pub fn pty_cwd(state: State<SshState>, id: String) -> Result<Option<String>, String> {
    let map = state.pty.lock().map_err(|e| e.to_string())?;
    let handle = map.get(&id).ok_or("terminal is not open")?;
    Ok(handle.child.process_id().and_then(proc_cwd))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn proc_cwd(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// macOS has no `/proc`: the kernel hands the current directory of one of the
/// user's own processes to `proc_pidinfo(PROC_PIDVNODEPATHINFO)` — what `lsof`
/// itself reads. `lsof -a -p <pid> -d cwd -Fn` is the fallback should that call
/// ever be refused.
#[cfg(target_os = "macos")]
pub fn proc_cwd(pid: u32) -> Option<String> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: plain C data, all zeroes is a valid value.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: `info` is a correctly sized out-parameter for this flavor.
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&mut info as *mut libc::proc_vnodepathinfo).cast(), size) };
    if n == size {
        // SAFETY: vip_path is MAXPATHLEN c_chars laid out contiguously.
        let raw: &[u8] = unsafe {
            std::slice::from_raw_parts(info.pvi_cdir.vip_path.as_ptr().cast::<u8>(), std::mem::size_of_val(&info.pvi_cdir.vip_path))
        };
        let path = std::ffi::CStr::from_bytes_until_nul(raw).ok()?.to_string_lossy().into_owned();
        return (!path.is_empty()).then_some(path);
    }
    let out = std::process::Command::new("/usr/sbin/lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    parse_lsof_cwd(&String::from_utf8_lossy(&out.stdout))
}

/// `lsof -Fn` output: one field per line, tagged by its first character —
/// `p<pid>`, `f<fd>` (here `fcwd`), then `n<path>`. The path is the `n` field.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_lsof_cwd(output: &str) -> Option<String> {
    output
        .lines()
        .find_map(|l| l.strip_prefix('n'))
        .map(str::to_string)
        .filter(|p| p.starts_with('/'))
}

/// Windows has no `/proc`, and another process's working directory is only
/// reachable by reading its PEB out of its memory — undocumented layout, and
/// different again for a 32-bit shell. So the sidebar can't follow a local
/// shell's directory here; `None` is what it already treats as "unknown".
#[cfg(windows)]
pub fn proc_cwd(_pid: u32) -> Option<String> {
    None
}

/// Kills every session owned by a window that has just been destroyed. React
/// cleanup does not reliably run when a webview is torn down, so this is what
/// stops a popped-out terminal's shell from outliving its window.
pub fn kill_owned_by(state: &SshState, window_label: &str) {
    if let Ok(mut map) = state.pty.lock() {
        for handle in map.values_mut().filter(|h| h.owner == window_label) {
            handle.terminate();
        }
    }
}

/// Kills the child; the reader thread then sees EOF, reaps it, and emits the
/// exit event. The handle is left in the map for the thread to remove, so the
/// exit code still gets reported.
#[tauri::command(async)]
pub fn pty_close(state: State<SshState>, id: String) -> Result<(), String> {
    let mut map = state.pty.lock().map_err(|e| e.to_string())?;
    if let Some(handle) = map.get_mut(&id) {
        handle.terminate();
    }
    Ok(())
}

/// Tears down every open terminal. Called at app exit so no shells or ssh
/// connections outlive the window.
/// Every SSH terminal still open, and how long since it was last used.
pub fn remote_activity(state: &SshState) -> Vec<(super::idle::IdleSession, std::time::Duration)> {
    let Ok(map) = state.pty.lock() else { return Vec::new() };
    map.iter()
        .filter_map(|(id, handle)| {
            let (name, activity) = handle.remote.as_ref()?;
            let session = super::idle::IdleSession { id: id.clone(), kind: "ssh", name: name.clone() };
            Some((session, activity.idle_for()))
        })
        .collect()
}

/// Ends an SSH terminal left unused past the limit. Its pty reports the exit
/// as usual; `remote:idle-closed` says why.
pub fn end_idle(state: &SshState, id: &str) {
    if let Ok(mut map) = state.pty.lock() {
        if let Some(handle) = map.get_mut(id) {
            handle.terminate();
        }
    }
}

/// Stay connected: these terminals count as just used.
pub fn touch(state: &SshState, ids: &[String]) {
    if let Ok(map) = state.pty.lock() {
        for id in ids {
            if let Some((_, activity)) = map.get(id).and_then(|h| h.remote.as_ref()) {
                activity.touch();
            }
        }
    }
}

pub fn kill_all(state: &SshState) {
    if let Ok(mut map) = state.pty.lock() {
        for (_, mut handle) in map.drain() {
            // The app is exiting, so a background SIGKILL thread may never
            // run: no grace period here.
            #[cfg(unix)]
            if let Some(pid) = handle.child.process_id() {
                session::kill_now(pid);
            }
            let _ = handle.child.kill();
            let _ = handle.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(auth: &str, key_path: Option<&str>) -> SshHost {
        SshHost {
            id: "h".into(),
            name: "Box".into(),
            host: "example.com".into(),
            port: 2222,
            username: "deploy".into(),
            auth: auth.into(),
            key_path: key_path.map(String::from),
            created_at: String::new(),
            has_saved_password: false,
            mcp_allowed: true,
        }
    }

    #[test]
    fn exec_runs_through_an_interactive_login_shell_and_execs() {
        let (shell, argv) = exec_via_shell("/bin/zsh", "claude", &["--resume".to_string()]);
        assert_eq!(shell, "/bin/zsh");
        assert_eq!(argv, ["-l", "-i", "-c", r#"exec "$0" "$@""#, "claude", "--resume"]);
    }

    #[test]
    fn exec_cwd_falls_back_to_home() {
        let home = std::env::temp_dir();
        assert_eq!(exec_cwd(None, &home), home);
        assert_eq!(exec_cwd(Some("  "), &home), home);
        assert_eq!(exec_cwd(Some("/definitely/not/a/dir"), &home), home);
        assert_eq!(exec_cwd(Some(home.to_str().unwrap()), &home), home);
    }

    #[test]
    fn exec_command_deserialises_with_optional_fields() {
        let cmd: PtyCommand = serde_json::from_str(r#"{"exec":{"program":"codex"}}"#).unwrap();
        match cmd {
            PtyCommand::Exec { exec } => {
                assert_eq!(exec.program, "codex");
                assert!(exec.args.is_empty());
                assert_eq!(exec.cwd, None);
            }
            _ => panic!("expected exec"),
        }
    }

    #[test]
    fn ssh_args_include_port_keepalive_and_target() {
        let args = ssh_args(&host("agent", None));
        assert_eq!(
            args,
            ["-p", "2222", "-o", "ServerAliveInterval=30", "-o", "ServerAliveCountMax=3", "deploy@example.com"]
        );
    }

    #[test]
    fn ssh_args_add_identity_only_for_key_auth() {
        let with = ssh_args(&host("key", Some("/home/me/.ssh/k")));
        assert!(with.windows(2).any(|w| w == ["-i", "/home/me/.ssh/k"]));
        let ignored = ssh_args(&host("password", Some("/home/me/.ssh/k")));
        assert!(!ignored.contains(&"-i".to_string()));
        let blank = ssh_args(&host("key", Some("  ")));
        assert!(!blank.contains(&"-i".to_string()));
    }

    #[test]
    fn local_shell_falls_back_to_sh() {
        assert_eq!(local_shell(Some("/usr/bin/zsh")), ("/usr/bin/zsh".to_string(), vec!["-l".to_string()]));
        assert_eq!(local_shell(Some("  ")).0, "/bin/sh");
        assert_eq!(local_shell(None).0, "/bin/sh");
    }

    #[test]
    #[cfg(not(windows))]
    fn proc_cwd_reads_this_process() {
        let cwd = proc_cwd(std::process::id()).expect("own cwd via /proc");
        assert_eq!(std::path::PathBuf::from(cwd), std::env::current_dir().unwrap());
        assert_eq!(proc_cwd(u32::MAX), None);
    }

    #[test]
    fn lsof_cwd_output_is_parsed() {
        assert_eq!(parse_lsof_cwd("p4242\nfcwd\nn/Users/me/My Projects/app\n").as_deref(), Some("/Users/me/My Projects/app"));
        assert_eq!(parse_lsof_cwd(""), None);
        assert_eq!(parse_lsof_cwd("p4242\nfcwd\n"), None);
    }

    #[test]
    fn session_ids_are_restricted() {
        assert!(valid_session_id("6f1c2b8e-1234-4abc-9def-0123456789ab").is_ok());
        assert!(valid_session_id("").is_err());
        assert!(valid_session_id("has space").is_err());
        assert!(valid_session_id("pty:output:x").is_err());
    }

    /// Real pty round trip: spawn `sh`, write a command, read its echo back,
    /// and confirm the child is reaped — the same primitives `pty_open` wires
    /// to events, minus the `AppHandle`.
    #[test]
    #[cfg(not(windows))]
    fn smoke_test_spawns_writes_and_reads_a_real_pty() {
        let mut cmd = CommandBuilder::new("sh");
        cmd.env("PS1", "$ ");
        let (mut handle, mut reader) = spawn(cmd, 80, 24).unwrap();
        handle.writer.write_all(b"echo devspro-pty-ok; exit\n").unwrap();
        handle.writer.flush().unwrap();

        let mut collected = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => collected.extend_from_slice(&buf[..n]),
            }
        }
        let text = String::from_utf8_lossy(&collected);
        assert!(text.contains("devspro-pty-ok"), "unexpected pty output: {text:?}");
        assert!(handle.child.wait().unwrap().success());
    }

    /// A background job in its own process group that ignores SIGHUP and
    /// SIGTERM outlives its shell unless the whole session is torn down; once
    /// it is, the reader gets EOF so the session can be reaped.
    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn terminating_a_session_kills_stubborn_background_jobs() {
        let mut cmd = CommandBuilder::new("sh");
        cmd.env("PS1", "$ ");
        let (mut handle, mut reader) = spawn(cmd, 80, 24).unwrap();
        let sid = handle.child.process_id().unwrap();
        handle
            .writer
            .write_all(b"(trap '' HUP TERM; while :; do sleep 1; done) &\n echo job-$((6*7))\n")
            .unwrap();
        handle.writer.flush().unwrap();
        let mut seen = String::new();
        let mut buf = [0u8; 1024];
        while !seen.contains("job-42") {
            let n = reader.read(&mut buf).unwrap();
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        assert!(session::members(sid).len() >= 2, "the job should share the session");

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while !matches!(reader.read(&mut buf), Ok(0) | Err(_)) {}
            let _ = tx.send(());
        });
        handle.terminate();
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok(),
            "the pty never reached EOF: a job survived"
        );
        let _ = handle.child.wait();
        assert!(session::members(sid).is_empty());
    }

    /// Runs `cmd` in a ConPTY the way `pty_open` does on Windows: read on one
    /// thread, wait for the process, then drop the handle so the reader sees
    /// EOF. Returns the output and the exit code.
    #[cfg(windows)]
    fn run_in_conpty(cmd: CommandBuilder) -> (String, u32) {
        let (mut handle, mut reader) = spawn(cmd, 80, 24).unwrap();
        let pump = std::thread::spawn(move || {
            let mut collected = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => collected.extend_from_slice(&buf[..n]),
                }
            }
            String::from_utf8_lossy(&collected).into_owned()
        });
        // ConPTY opens by asking the terminal where the cursor is (`ESC[6n`)
        // and holds the program until it hears back. xterm.js answers that
        // itself in the app; here the reply is sent up front.
        handle.writer.write_all(b"\x1b[1;1R").unwrap();
        handle.writer.flush().unwrap();
        let code = handle.child.wait().unwrap().exit_code();
        drop(handle);
        (pump.join().unwrap(), code)
    }

    #[cfg(windows)]
    #[test]
    fn smoke_test_runs_a_program_in_a_conpty_and_sees_it_exit() {
        let mut cmd = CommandBuilder::new("cmd.exe");
        cmd.args(["/d", "/c", "echo devspro-pty-ok& exit 3"]);
        let (text, code) = run_in_conpty(cmd);
        assert!(text.contains("devspro-pty-ok"), "unexpected pty output: {text:?}");
        assert_eq!(code, 3);
    }

    /// AI agents installed through npm are `.cmd` shims on Windows; the exec
    /// path hands their resolved path straight to the PTY.
    #[cfg(windows)]
    #[test]
    fn a_cmd_shim_runs_directly_in_a_conpty() {
        let dir = std::env::temp_dir().join(format!("devspro-pty-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("agent.cmd");
        std::fs::write(&shim, "@echo off\r\necho shim-ran %1\r\n").unwrap();
        let mut cmd = CommandBuilder::new(&shim);
        cmd.arg("--resume");
        let (text, code) = run_in_conpty(cmd);
        assert!(text.contains("shim-ran --resume"), "unexpected pty output: {text:?}");
        assert_eq!(code, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_shell_is_something_runnable() {
        let (shell, _) = windows_shell();
        assert!(std::path::Path::new(&shell).is_file() || shell == "cmd.exe", "{shell}");
    }
}
