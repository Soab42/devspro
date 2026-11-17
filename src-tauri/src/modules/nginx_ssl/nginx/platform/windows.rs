//! Windows. Three things differ from every Linux package, and none of them is just a
//! matter of which directory to look in:
//!
//! 1. **The config path nginx reports is relative.** The official builds are configured
//!    `--prefix= --conf-path=conf/nginx.conf`, so `nginx -V` hands back `conf/nginx.conf`
//!    with nothing to anchor it to.
//! 2. **nginx resolves that against the current working directory, not its own
//!    executable.** Run `nginx -t` from `D:\` and it looks for `D:\/conf/nginx.conf` and
//!    declares the whole configuration broken. Hence `prefix_for` — nginx's `-p` is not
//!    optional here, it is the only thing that makes an invocation from anywhere else work.
//! 3. **There is no `conf.d`.** No such directory ships, and nothing in the shipped
//!    nginx.conf includes one — so the Linux approach of dropping in a file has nowhere to
//!    drop it. DevsPro instead splices one marker-wrapped `include` line into `http{}`.

use std::fs;
use std::path::Path;

use crate::elevate::Operation;

use super::{MARKER_BEGIN, MARKER_END};

/// Directories that hold `nginx.exe` directly.
const DIRECT_ROOTS: &[&str] = &[r"C:\nginx", r"C:\Program Files\nginx"];

/// Directories holding one versioned subdirectory per install, each with its own
/// `nginx.exe` — Laragon's `nginx-1.22.0`, Chocolatey's `nginx-1.25.3`.
const VERSIONED_ROOTS: &[&str] = &[r"C:\laragon\bin\nginx", r"C:\tools"];

pub fn find_binary() -> Option<String> {
    // PATH comes first here, the opposite of the Unix backend's order, because Windows has
    // no canonical install location for nginx at all — so a copy the user has put on PATH
    // is a deliberate choice, and the scan below is only a fallback for bundles (Laragon,
    // Chocolatey) that don't add themselves. It also settles which install wins when
    // several are present, without this module having to rank version numbers.
    if let Some(found) = super::which_nginx() {
        return Some(found);
    }

    for root in DIRECT_ROOTS {
        let candidate = Path::new(root).join("nginx.exe");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    VERSIONED_ROOTS.iter().find_map(|root| first_nested_nginx(Path::new(root)))
}

fn first_nested_nginx(root: &Path) -> Option<String> {
    fs::read_dir(root).ok()?.flatten().find_map(|entry| {
        let candidate = entry.path().join("nginx.exe");
        candidate
            .is_file()
            .then(|| candidate.to_string_lossy().to_string())
    })
}

/// Anchors the relative `--conf-path` from `nginx -V` to the install directory.
///
/// nginx itself would anchor it to the working directory, which is meaningless for reading
/// the file here — but it is the same answer, because every invocation this module makes
/// passes `prefix_for()` as `-p`, and that prefix *is* the install directory.
pub fn resolve_config_path(reported: &str, binary_path: &str) -> Option<String> {
    let reported_path = Path::new(reported);
    if reported_path.is_absolute() {
        return Some(reported.to_string());
    }
    Some(install_dir(binary_path)?.join(reported_path).to_string_lossy().to_string())
}

/// The folder nginx is installed in: where `nginx.exe` really lives.
///
/// Not always the folder of the path it was found at. winget installs nginx as a
/// "portable" package under `WinGet\Packages\nginxinc.nginx_…\nginx-<version>\` and puts
/// a symlink to it in `WinGet\Links`, the one folder it adds to PATH. `Links` holds only
/// links, so taken as the prefix it has no `conf\` or `logs\` and nginx cannot start or
/// reload. Following the link gives the real install folder.
pub fn install_dir(binary_path: &str) -> Option<std::path::PathBuf> {
    let real = fs::canonicalize(binary_path)
        .map(|p| without_verbatim_prefix(&p))
        .unwrap_or_else(|_| Path::new(binary_path).to_path_buf());
    real.parent().map(Path::to_path_buf)
}

/// `canonicalize` answers in the `\\?\C:\…` form, which nginx and every message shown
/// to the user should not see. A UNC share (`\\?\UNC\server\…`) goes back to `\\server\…`.
fn without_verbatim_prefix(path: &Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{unc}"));
    }
    std::path::PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
}

/// nginx's `-p`: the install directory, forward-slashed and with a trailing slash, which
/// is the form nginx concatenates its relative paths onto.
pub fn prefix_for(binary_path: &str) -> Option<String> {
    let install_dir = install_dir(binary_path)?;
    let mut prefix = to_config_path(&install_dir.to_string_lossy());
    if !prefix.ends_with('/') {
        prefix.push('/');
    }
    Some(prefix)
}

/// One operation: splice `include <our sites>;` into `http{}`, replacing it if already
/// there.
///
/// No `conf.d` step and no legacy-cleanup step, unlike Unix. There is no `conf.d` to write
/// into, and there is no legacy block to clean up — the append-at-the-end bug that
/// `RemoveMarkedBlock` undoes on Linux predates DevsPro running on Windows at all, so
/// emitting it here would only find our own freshly-written block and delete it.
pub fn wire_in_sites_ops(config_path: &str, sites_glob: &str) -> Result<Vec<Operation>, String> {
    Ok(vec![Operation::EnsureIncludeInHttpBlock {
        config_path: config_path.to_string(),
        marker_begin: MARKER_BEGIN.to_string(),
        marker_end: MARKER_END.to_string(),
        include_line: format!("include {};", super::super::quoted_config_path(sites_glob)),
    }])
}

/// The bundle this nginx came with, when it came with one: the bundle starts and stops it,
/// from its own control panel, so DevsPro leaves that to it.
pub fn bundle_of(binary_path: &str) -> Option<&'static str> {
    let path = binary_path.to_ascii_lowercase().replace('/', "\\");
    [
        ("\\laragon\\", "Laragon"),
        ("\\xampp\\", "XAMPP"),
        ("\\wamp64\\", "WampServer"),
        ("\\wamp\\", "WampServer"),
    ]
    .into_iter()
    .find(|(folder, _)| path.contains(folder))
    .map(|(_, name)| name)
}

/// Starts nginx as DevsPro's own background process, with its real install folder as the
/// prefix. Not elevated: nginx on Windows needs no administrator rights to listen on 80
/// and 443, and an unelevated master is one DevsPro can stop again.
///
/// nginx stays in the foreground as its master process, so a bad config or a taken port
/// shows as the process ending at once; what it printed is the reason.
pub fn start(binary_path: &str) -> Result<String, String> {
    let dir = install_dir(binary_path).ok_or("nginx's install folder couldn't be worked out")?;
    let prefix = prefix_for(binary_path).ok_or("nginx's install folder couldn't be worked out")?;
    let log_path = std::env::temp_dir().join("devspro-nginx-start.log");
    let log = fs::File::create(&log_path).map_err(|e| format!("couldn't start nginx: {e}"))?;
    let mut child = crate::modules::tools::command(binary_path)
        .args(["-p", &prefix])
        .current_dir(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| format!("couldn't start nginx: {e}"))?;
    std::thread::sleep(std::time::Duration::from_millis(1500));
    match child.try_wait() {
        Ok(Some(status)) => {
            let said = fs::read_to_string(&log_path).unwrap_or_default();
            let said = said.trim();
            Err(if said.is_empty() {
                format!("nginx stopped as soon as it started ({status})")
            } else {
                said.to_string()
            })
        }
        _ => Ok("nginx started. DevsPro stops it again when DevsPro quits.".to_string()),
    }
}

/// `nginx -s stop`, with the same prefix it was started with, so it finds the pid file.
pub fn stop(binary_path: &str) -> Result<String, String> {
    let dir = install_dir(binary_path).ok_or("nginx's install folder couldn't be worked out")?;
    let prefix = prefix_for(binary_path).ok_or("nginx's install folder couldn't be worked out")?;
    let out = crate::modules::tools::command(binary_path)
        .args(["-p", &prefix, "-s", "stop"])
        .current_dir(&dir)
        .output()
        .map_err(|e| format!("couldn't stop nginx: {e}"))?;
    if out.status.success() {
        // `-s stop` only signals; the master shuts down and removes its pid file a moment
        // later. Waiting for that means the status read right after says "not running".
        let pid_file = dir.join("logs").join("nginx.pid");
        for _ in 0..50 {
            if !pid_file.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok("nginx stopped".to_string())
    } else {
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        Err(format!("couldn't stop nginx: {}", said.trim()))
    }
}

/// `winget`, when it is present — Windows 10 1809 and later ship it, older builds don't.
/// Reported as `None` when it is missing so the UI offers a copyable command instead of a
/// button that would fail.
pub fn package_manager() -> Option<String> {
    crate::modules::tools::is_available("winget").then(|| "winget".to_string())
}

/// nginx Inc's own build. Not `nginx.nginx` — the id that would mirror every other
/// vendor's naming simply doesn't exist in the winget repository, and `freenginx.nginx` is
/// the fork rather than nginx itself.
pub fn install_packages() -> Vec<String> {
    vec!["nginxinc.nginx".to_string()]
}

/// Rewrites a Windows path into the form nginx wants inside a config file.
///
/// nginx treats a backslash as an escape character when parsing directive arguments, so
/// `C:\Users\me\certs\site.pem` reaches it with the escapes consumed and the path broken.
/// Forward slashes are what nginx's own Windows documentation uses and it accepts them
/// everywhere a path is expected.
pub fn to_config_path(path: &str) -> String {
    path.replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// winget's `Links\nginx.exe` is a symlink; nginx's prefix is where it points.
    #[test]
    fn a_symlinked_binary_is_followed_to_its_real_install_folder() {
        let base = std::env::temp_dir().join(format!("devspro-nginx-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let real = base.join("Packages").join("nginx-1.31.8");
        let links = base.join("Links");
        fs::create_dir_all(real.join("conf")).unwrap();
        fs::create_dir_all(&links).unwrap();
        fs::write(real.join("nginx.exe"), b"").unwrap();
        let link = links.join("nginx.exe");
        // Making a symlink needs Developer Mode or an elevated process; without
        // either there is nothing to test here.
        if std::os::windows::fs::symlink_file(real.join("nginx.exe"), &link).is_err() {
            let _ = fs::remove_dir_all(&base);
            return;
        }
        let link = link.to_string_lossy().to_string();
        // The temp folder may be spelt in its short 8.3 form; the answer is the long one.
        let real = without_verbatim_prefix(&fs::canonicalize(&real).unwrap());
        let real_dir = to_config_path(&real.to_string_lossy());
        assert_eq!(prefix_for(&link), Some(format!("{real_dir}/")));
        assert_eq!(
            resolve_config_path("conf/nginx.conf", &link).map(|p| to_config_path(&p)),
            Some(format!("{real_dir}/conf/nginx.conf"))
        );
        fs::remove_dir_all(&base).unwrap();
    }

    /// Starts and stops a real nginx. Run with `--ignored` and `DEVSPRO_NGINX_E2E` set to
    /// an `nginx.exe` whose config listens on a free port, reached through a link (a
    /// junction will do) the way winget's `Links` reaches its install folder.
    #[test]
    #[ignore]
    fn a_real_nginx_starts_through_its_link_and_stops() {
        let Ok(bin) = std::env::var("DEVSPRO_NGINX_E2E") else {
            return;
        };
        let real = install_dir(&bin).unwrap();
        assert_ne!(real, Path::new(&bin).parent().unwrap(), "expected {bin} to be reached through a link");
        let pid = real.join("logs").join("nginx.pid");

        let started = start(&bin);
        assert!(started.is_ok(), "{started:?}");
        assert!(pid.is_file(), "no pid file at {}", pid.display());

        let stopped = stop(&bin);
        assert!(stopped.is_ok(), "{stopped:?}");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(!pid.exists(), "still running: {}", pid.display());
    }

    #[test]
    fn a_bundles_nginx_is_left_to_the_bundle() {
        assert_eq!(bundle_of(r"C:\laragon\bin\nginx\nginx-1.22.0\nginx.exe"), Some("Laragon"));
        assert_eq!(bundle_of(r"C:\xampp\nginx\nginx.exe"), Some("XAMPP"));
        assert_eq!(bundle_of(r"C:\wamp64\bin\nginx\nginx.exe"), Some("WampServer"));
        assert_eq!(bundle_of("C:/Laragon/bin/nginx/nginx.exe"), Some("Laragon"));
        assert_eq!(bundle_of(r"C:\nginx\nginx.exe"), None);
        assert_eq!(
            bundle_of(r"C:\Users\me\AppData\Local\Microsoft\WinGet\Links\nginx.exe"),
            None
        );
    }

    #[test]
    fn the_verbatim_prefix_canonicalize_adds_is_taken_off() {
        assert_eq!(without_verbatim_prefix(Path::new(r"\\?\C:\nginx\nginx.exe")), Path::new(r"C:\nginx\nginx.exe"));
        assert_eq!(without_verbatim_prefix(Path::new(r"\\?\UNC\srv\share\nginx.exe")), Path::new(r"\\srv\share\nginx.exe"));
        assert_eq!(without_verbatim_prefix(Path::new(r"C:\nginx")), Path::new(r"C:\nginx"));
    }

    #[test]
    fn anchors_a_relative_conf_path_to_the_install_directory() {
        // Exactly what `nginx -V` reports on the official Windows builds.
        assert_eq!(
            resolve_config_path("conf/nginx.conf", r"C:\nginx\nginx.exe").as_deref(),
            Some(r"C:\nginx\conf/nginx.conf")
        );
    }

    #[test]
    fn leaves_an_absolute_conf_path_alone() {
        assert_eq!(
            resolve_config_path(r"C:\custom\nginx.conf", r"C:\nginx\nginx.exe").as_deref(),
            Some(r"C:\custom\nginx.conf")
        );
    }

    /// A missing or wrong `-p` is the difference between `nginx -t` passing and it
    /// reporting the entire configuration broken, so the exact shape matters.
    #[test]
    fn prefix_is_the_forward_slashed_install_directory_with_a_trailing_slash() {
        assert_eq!(
            prefix_for(r"C:\laragon\bin\nginx\nginx-1.22.0\nginx.exe").as_deref(),
            Some("C:/laragon/bin/nginx/nginx-1.22.0/")
        );
    }

    #[test]
    fn config_paths_are_forward_slashed_so_nginx_does_not_read_them_as_escapes() {
        assert_eq!(
            to_config_path(r"C:\Users\me\AppData\Roaming\DevsPro\certs\app.test.pem"),
            "C:/Users/me/AppData/Roaming/DevsPro/certs/app.test.pem"
        );
        // Already-forward-slashed input is left as it is.
        assert_eq!(to_config_path("C:/nginx/conf"), "C:/nginx/conf");
    }

    #[test]
    fn wiring_is_a_single_include_spliced_into_the_http_block() {
        let ops = wire_in_sites_ops(
            r"C:\nginx\conf\nginx.conf",
            r"C:\Users\me\AppData\Roaming\DevsPro\nginx\sites\*.conf",
        )
        .expect("windows wiring never fails to build");
        assert_eq!(ops.len(), 1, "no conf.d step and no legacy cleanup on Windows");
        match &ops[0] {
            Operation::EnsureIncludeInHttpBlock { include_line, .. } => assert_eq!(
                include_line,
                r#"include "C:/Users/me/AppData/Roaming/DevsPro/nginx/sites/*.conf";"#
            ),
            other => panic!("expected an http-block include, got {other:?}"),
        }
    }
}
