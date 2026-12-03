pub mod platform;
pub mod render;

use serde::Serialize;

pub use platform::to_config_path;

/// A path as a single nginx directive argument: converted by `to_config_path`, then
/// double-quoted. Unquoted, a space splits it into two arguments — and on Windows the
/// app's own data directory sits under `C:/Users/<name>/`, where a space in the account
/// name is ordinary, so `include`, `ssl_certificate` and the logs all break at once.
/// Inside quotes nginx still treats `\` as an escape, so it and `"` are escaped too.
pub fn quoted_config_path(path: &str) -> String {
    let path = to_config_path(path).replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{path}\"")
}

#[derive(Debug, Serialize, Clone)]
pub struct NginxDetection {
    pub found: bool,
    pub binary_path: Option<String>,
    pub version: Option<String>,
    pub config_path: Option<String>,
    /// The elevated package manager that can install nginx here — `apt`/`dnf`/`pacman` on
    /// Linux, `winget` on Windows — which lets the UI offer a real "Install nginx" button
    /// instead of just a copyable command. `brew` on macOS when Homebrew is installed —
    /// that install runs as the user, never through the helper, since brew must not run
    /// as root. `None` on a Windows old enough to predate winget.
    pub package_manager: Option<String>,
    pub pid_file: Option<String>,
    /// Whether the pid in `pid_file` is a live nginx right now — not merely whether the
    /// file exists, which a crash or a killed process leaves behind.
    pub running: bool,
    /// How `binary_path` was found — see `locate`. Filled in by the caller.
    pub source: Option<super::locate::Source>,
    /// The bundle that starts and stops it (Laragon, XAMPP, WampServer), on Windows.
    /// `None` when DevsPro does, which is always the case on Linux.
    pub managed_by: Option<String>,
}

/// Every place nginx is usually installed on this OS. `locate` tries the running
/// process and the remembered path first, and falls back to this.
pub fn find_binary() -> Option<String> {
    platform::find_binary()
}

/// Everything about the nginx at `binary_path`, or "not found" for `None`.
pub fn detect_with(binary_path: Option<String>) -> NginxDetection {
    let version = binary_path.as_deref().and_then(nginx_version);
    let compiled = binary_path.as_deref().and_then(compile_settings).unwrap_or_default();
    let resolve = |reported: &str| {
        binary_path
            .as_deref()
            .and_then(|bin| platform::resolve_config_path(reported, bin))
    };
    let config_path = flag(&compiled, "--conf-path=").and_then(resolve);
    let pid_file = binary_path.as_ref().and_then(|_| {
        flag(&compiled, "--pid-path=")
            .map(str::to_string)
            .or_else(|| flag(&compiled, "--prefix=").map(|p| format!("{}/logs/nginx.pid", p.trim_end_matches('/'))))
            .or_else(|| cfg!(windows).then(|| "logs/nginx.pid".to_string()))
            .and_then(|reported| resolve(&reported))
    });
    let running = pid_file
        .as_deref()
        .is_some_and(|f| super::locate::pid_is_live(std::path::Path::new(f), super::web_server::WebServer::Nginx));
    let managed_by = binary_path.as_deref().and_then(platform::bundle_of).map(String::from);
    NginxDetection {
        found: binary_path.is_some(),
        binary_path,
        version,
        config_path,
        package_manager: platform::package_manager(),
        managed_by,
        pid_file,
        running,
        source: None,
    }
}

pub(crate) fn package_manager() -> Option<String> {
    platform::package_manager()
}

fn nginx_version(bin: &str) -> Option<String> {
    let output = crate::modules::tools::command(bin).arg("-v").output().ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// What `nginx -V` prints: the `--conf-path=`, `--pid-path=` and `--prefix=` it was built
/// with, among the rest.
///
/// Those values are resolved before use, which is what the Windows builds force: they
/// report `conf/nginx.conf`, relative to a prefix nginx only computes at run time, so the
/// raw value can't be opened or handed to `conf.d` discovery as-is.
fn compile_settings(bin: &str) -> Option<String> {
    let output = crate::modules::tools::command(bin).arg("-V").output().ok()?;
    Some(String::from_utf8_lossy(&output.stderr).to_string())
}

fn flag<'a>(compiled: &'a str, name: &str) -> Option<&'a str> {
    compiled
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix(name))
        .filter(|value| !value.is_empty())
}

/// Every elevated operation needed to make nginx include DevsPro's site files, in the
/// order they must be applied. What that takes is genuinely different per OS — a drop-in
/// file in `conf.d` on Unix, a spliced `include` inside `http{}` on Windows — so the whole
/// list comes from `platform` rather than being assembled by the caller.
pub fn wire_in_sites_ops(
    config_path: &str,
    sites_glob: &str,
) -> Result<Vec<crate::elevate::Operation>, String> {
    platform::wire_in_sites_ops(config_path, sites_glob)
}

/// `nginx -t` followed by a reload, the pair that ends every site-changing manifest.
/// Grouped here because both need the same `-p` prefix, and forgetting it on Windows makes
/// the test report the user's entire configuration broken.
pub fn test_and_reload_ops(binary_path: &str) -> Vec<crate::elevate::Operation> {
    let prefix = platform::prefix_for(binary_path);
    vec![
        crate::elevate::Operation::RunNginxTest {
            binary_path: binary_path.to_string(),
            prefix: prefix.clone(),
        },
        crate::elevate::Operation::ReloadNginx {
            binary_path: binary_path.to_string(),
            prefix,
        },
    ]
}

/// Whether this nginx is the user's own process rather than a system service — a
/// Homebrew nginx on macOS. Its config test and reload then run unelevated, after the
/// manifest (`test_and_reload_unelevated`), instead of as root inside it. Always false on
/// Linux and Windows.
pub fn runs_as_user(config_path: &str) -> bool {
    #[cfg(unix)]
    {
        platform::runs_as_user(config_path)
    }
    #[cfg(windows)]
    {
        let _ = config_path;
        false
    }
}

/// The unelevated counterpart of `test_and_reload_ops`, for an nginx that `runs_as_user`.
/// `Ok(Some(note))` when the config is fine but nginx isn't running to reload.
pub fn test_and_reload_unelevated(binary_path: &str) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        let pid_file = detect_with(Some(binary_path.to_string())).pid_file;
        platform::macos::test_and_reload(binary_path, pid_file.as_deref())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = binary_path;
        Ok(None)
    }
}

#[tauri::command(async)]
pub fn nginx_ssl_detect_nginx(db: tauri::State<crate::db::Db>) -> NginxDetection {
    super::locate::detect_nginx(&db)
}

/// Starts nginx: as DevsPro's own process on Windows, through systemd elsewhere.
#[tauri::command(async)]
pub fn nginx_ssl_start_nginx(app: tauri::AppHandle, db: tauri::State<crate::db::Db>) -> Result<String, String> {
    let nginx = controllable(&db)?;
    if nginx.running {
        return Ok("nginx is already running".to_string());
    }
    #[cfg(windows)]
    {
        let _ = app;
        platform::start(nginx.binary_path.as_deref().unwrap_or_default())
            .map_err(|e| super::port_conflict::explain(&e, super::web_server::WebServer::Nginx))
    }
    #[cfg(target_os = "macos")]
    {
        platform::macos::start(&app, nginx.binary_path.as_deref().unwrap_or_default(), nginx.pid_file.as_deref())
            .map_err(|e| super::port_conflict::explain(&e, super::web_server::WebServer::Nginx))
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    service_control(&app, "start")
}

/// Stops nginx: `nginx -s stop` on Windows, through systemd elsewhere.
#[tauri::command(async)]
pub fn nginx_ssl_stop_nginx(app: tauri::AppHandle, db: tauri::State<crate::db::Db>) -> Result<String, String> {
    let nginx = controllable(&db)?;
    #[cfg(windows)]
    {
        let _ = app;
        if !nginx.running {
            return Ok("nginx isn't running".to_string());
        }
        platform::stop(nginx.binary_path.as_deref().unwrap_or_default())
    }
    #[cfg(target_os = "macos")]
    {
        platform::macos::stop(&app, nginx.binary_path.as_deref().unwrap_or_default(), nginx.pid_file.as_deref())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let _ = nginx;
        service_control(&app, "stop")
    }
}

/// The detected nginx, when DevsPro is the one to start and stop it.
fn controllable(db: &crate::db::Db) -> Result<NginxDetection, String> {
    let nginx = super::locate::detect_nginx(db);
    if !nginx.found {
        return Err("nginx isn't installed".to_string());
    }
    if let Some(bundle) = &nginx.managed_by {
        return Err(format!("this nginx came with {bundle}, so start and stop it from {bundle}"));
    }
    Ok(nginx)
}

/// `systemctl start|stop nginx`, through the elevated helper. macOS starts and stops
/// nginx as the user instead — see `platform::macos`.
#[cfg(all(not(windows), not(target_os = "macos")))]
fn service_control(app: &tauri::AppHandle, action: &str) -> Result<String, String> {
    let manifest = crate::elevate::OperationManifest {
        allowed_write_prefix: String::new(),
        operations: vec![crate::elevate::Operation::ServiceControl {
            action: action.to_string(),
            unit: "nginx".to_string(),
        }],
    };
    match crate::elevate::run(app, manifest)?.first() {
        Some(r) if r.success => Ok(r.message.clone()),
        Some(r) => Err(r.message.clone()),
        None => Err("helper returned no results".to_string()),
    }
}

/// On quitting, stops the nginx DevsPro starts and stops itself on Windows. A bundle's
/// nginx is left to the bundle, and on Linux nginx is a system service that outlives
/// DevsPro on purpose.
pub fn on_exit(app: &tauri::AppHandle) {
    #[cfg(windows)]
    {
        use tauri::Manager;
        let db = app.state::<crate::db::Db>();
        if let Ok(nginx) = controllable(&db) {
            if nginx.running {
                let _ = platform::stop(nginx.binary_path.as_deref().unwrap_or_default());
            }
        }
    }
    #[cfg(not(windows))]
    let _ = app;
}

#[tauri::command(async)]
pub fn nginx_ssl_install_nginx(app: tauri::AppHandle) -> Result<String, String> {
    let manager = platform::package_manager()
        .ok_or_else(|| "no supported package manager (apt/dnf/pacman/winget) was found".to_string())?;
    // Homebrew, on macOS only: as the user, never through the helper (which refuses it).
    if manager == "brew" {
        return super::brew::install(&platform::install_packages(), &[]);
    }

    let manifest = crate::elevate::OperationManifest {
        allowed_write_prefix: super::app_root_dir(&app)?.to_string_lossy().to_string(),
        operations: vec![crate::elevate::Operation::InstallPackage {
            manager,
            // The package is named differently in every repository — `nginx` for apt,
            // `nginxinc.nginx` for winget — so it comes from the platform, not from here.
            packages: platform::install_packages(),
            pinned: Default::default(),
        }],
    };

    let results = crate::elevate::run(&app, manifest)?;
    match results.first() {
        Some(r) if r.success => Ok(r.message.clone()),
        Some(r) => Err(r.message.clone()),
        None => Err("helper returned no results".to_string()),
    }
}

#[cfg(test)]
mod quoting_tests {
    use super::*;

    #[test]
    fn a_path_with_a_space_stays_one_argument() {
        assert_eq!(
            quoted_config_path("C:/Users/MD. Talha/AppData/Roaming/com.codevionix.devspro/nginx/sites/*.conf"),
            r#""C:/Users/MD. Talha/AppData/Roaming/com.codevionix.devspro/nginx/sites/*.conf""#
        );
    }

    #[test]
    fn a_quote_in_the_path_cannot_end_the_argument_early() {
        assert_eq!(quoted_config_path(r#"/srv/a"b"#), r#""/srv/a\"b""#);
    }
}
