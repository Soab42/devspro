//! macOS: starting, stopping and reloading nginx without root.
//!
//! Homebrew's nginx belongs to the user — its config, logs, pid file and temp
//! directories all live under the Homebrew prefix, owned by them — and is meant to run as
//! them: `brew services start nginx` registers a per-user LaunchAgent. Since macOS 10.14
//! an unprivileged process may bind ports below 1024, so it serves 80 and 443 as is.
//! Nothing here goes through the elevated helper, whose `ServiceControl` drives systemd on
//! Linux and only system launchd daemons on macOS.
//!
//! MacPorts is the exception: its nginx is a root launchd daemon (`org.macports.nginx`),
//! started and stopped through the helper like a Linux service.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::modules::nginx_ssl::brew;
use crate::modules::nginx_ssl::locate::pid_is_live;
use crate::modules::nginx_ssl::web_server::WebServer;

const MACPORTS_LABEL: &str = "org.macports.nginx";
const MACPORTS_PLIST: &str = "/Library/LaunchDaemons/org.macports.nginx.plist";

/// Who starts and stops the nginx at a given path.
#[derive(Debug, PartialEq)]
pub enum Control {
    /// `brew services`, under this formula name (`nginx`, or a tap's `nginx-full`).
    Brew(String),
    /// A root launchd daemon, through the helper's `ServiceControl`.
    LaunchDaemon(&'static str),
    /// The binary itself: `nginx` to start (it daemonizes), `nginx -s stop` to stop.
    Direct,
}

pub fn control_for(binary_path: &str) -> Control {
    if brew::find().is_some() {
        if let Some(formula) = brew::formula_of(binary_path) {
            return Control::Brew(formula);
        }
    }
    if binary_path.starts_with("/opt/local/") && Path::new(MACPORTS_PLIST).is_file() {
        return Control::LaunchDaemon(MACPORTS_LABEL);
    }
    Control::Direct
}

fn live(pid_file: Option<&str>) -> bool {
    pid_file.is_some_and(|f| pid_is_live(Path::new(f), WebServer::Nginx))
}

/// Waits up to `timeout` for nginx's pid file to name a live (or no live) nginx.
fn wait_for(pid_file: Option<&str>, running: bool, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        if live(pid_file) == running {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn output_text(out: &std::process::Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    )
    .trim()
    .to_string()
}

/// `nginx -t`, as the user. Its output is the reason a start or reload would fail.
pub fn test(binary_path: &str) -> Result<(), String> {
    let out = crate::modules::tools::command(binary_path)
        .arg("-t")
        .output()
        .map_err(|e| format!("failed to run {binary_path} -t: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(output_text(&out))
    }
}

/// Starts the binary directly. nginx forks into the background and only then points its
/// stderr at the error log, so a pipe on stderr could be held open by the daemon for its
/// whole life; a file is read once the foreground process has exited instead.
fn start_direct(binary_path: &str) -> Result<(), String> {
    let log = std::env::temp_dir().join(format!("devspro-nginx-start-{}.log", std::process::id()));
    let file = std::fs::File::create(&log).map_err(|e| format!("could not create {}: {e}", log.display()))?;
    let status = crate::modules::tools::command(binary_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(file)
        .status()
        .map_err(|e| format!("failed to run {binary_path}: {e}"));
    let said = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    match status? {
        s if s.success() => Ok(()),
        _ => Err(if said.trim().is_empty() {
            format!("{binary_path} exited with an error")
        } else {
            said.trim().to_string()
        }),
    }
}

fn elevated_service(app: &tauri::AppHandle, action: &str, label: &str) -> Result<String, String> {
    let manifest = crate::elevate::OperationManifest {
        allowed_write_prefix: String::new(),
        operations: vec![crate::elevate::Operation::ServiceControl {
            action: action.to_string(),
            unit: label.to_string(),
        }],
    };
    match crate::elevate::run(app, manifest)?.first() {
        Some(r) if r.success => Ok(r.message.clone()),
        Some(r) => Err(r.message.clone()),
        None => Err("helper returned no results".to_string()),
    }
}

/// Starts nginx as the user, then waits for it to be up — a LaunchAgent that exits at
/// once still makes `brew services start` succeed, so its word alone proves nothing.
pub fn start(app: &tauri::AppHandle, binary_path: &str, pid_file: Option<&str>) -> Result<String, String> {
    let control = control_for(binary_path);
    // The user's own nginx is checked first, as the user, so a broken config is reported
    // in nginx's own words rather than as a service that never came up. (A root daemon's
    // logs aren't the user's to open, so its test would fail for the wrong reason.)
    if control != Control::LaunchDaemon(MACPORTS_LABEL) {
        test(binary_path)?;
    }
    let said = match control {
        Control::Brew(formula) => brew::services("start", &formula)?,
        Control::LaunchDaemon(label) => elevated_service(app, "start", label)?,
        Control::Direct => {
            start_direct(binary_path)?;
            "started nginx".to_string()
        }
    };
    if pid_file.is_none() || wait_for(pid_file, true, Duration::from_secs(5)) {
        return Ok(said);
    }
    Err(format!(
        "{said}, but nginx isn't running — it most likely exited at once; its error log (under {}/var/log/nginx for Homebrew) says why",
        brew::prefix().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "/opt/homebrew".to_string())
    ))
}

/// Stops nginx. A Homebrew nginx may have been started either way — by `brew services` or
/// by hand — so the service is stopped first and anything still running is then told to
/// stop directly.
pub fn stop(app: &tauri::AppHandle, binary_path: &str, pid_file: Option<&str>) -> Result<String, String> {
    match control_for(binary_path) {
        Control::LaunchDaemon(label) => return elevated_service(app, "stop", label),
        Control::Brew(formula) => {
            // "Service `nginx` is not started" when it was started by hand: not an error.
            let said = brew::services("stop", &formula);
            if !live(pid_file) || wait_for(pid_file, false, Duration::from_secs(3)) {
                return Ok(said.unwrap_or_else(|_| "stopped nginx".to_string()));
            }
        }
        Control::Direct => {}
    }
    if pid_file.is_some() && !live(pid_file) {
        return Ok("nginx isn't running".to_string());
    }
    let out = crate::modules::tools::command(binary_path)
        .args(["-s", "stop"])
        .output()
        .map_err(|e| format!("failed to run {binary_path} -s stop: {e}"))?;
    if !out.status.success() {
        return Err(output_text(&out));
    }
    wait_for(pid_file, false, Duration::from_secs(5));
    Ok("stopped nginx".to_string())
}

/// `nginx -t` and, when it is running, `nginx -s reload` — both as the user, for an nginx
/// that `runs_as_user`. `Ok(Some(note))` when there was nothing to reload.
pub fn test_and_reload(binary_path: &str, pid_file: Option<&str>) -> Result<Option<String>, String> {
    test(binary_path)?;
    if !live(pid_file) {
        return Ok(Some(
            "The configuration is in place, but nginx is not running — start it on the nginx tab to serve it.".to_string(),
        ));
    }
    let out = crate::modules::tools::command(binary_path)
        .args(["-s", "reload"])
        .output()
        .map_err(|e| format!("failed to run {binary_path} -s reload: {e}"))?;
    if out.status.success() {
        Ok(None)
    } else {
        Err(output_text(&out))
    }
}
