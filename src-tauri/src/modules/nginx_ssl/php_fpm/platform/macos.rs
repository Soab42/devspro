//! macOS: Homebrew's PHP. Each installed version keeps its config under
//! `<prefix>/etc/php/<X.Y>/` (`/opt/homebrew` on Apple Silicon, `/usr/local` on Intel),
//! and its pool's `listen =` in `php-fpm.d/www.conf` says where it serves — TCP
//! `127.0.0.1:9000` out of the box, for every version alike.
//!
//! As on Linux, a version is *available* when its pool is actually running. Because every
//! version defaults to the same port, a live listener on 9000 doesn't say which version it
//! is; the process holding the port is asked for its executable, whose Cellar path names
//! the version. Pools run as the user, started with `brew services` — never through the
//! elevated helper, since Homebrew refuses to run as root.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::super::PhpFpmVersion;
use super::{fastcgi_pass_for_listen, keg_php_version, parse_listen};
use crate::modules::nginx_ssl::brew;

/// One PHP version Homebrew has installed, whether or not its pool runs.
#[derive(Debug, Clone)]
struct Installed {
    version: String,
    /// What `brew services` and `brew install` call it: `php` for the newest, `php@X.Y`
    /// for the others.
    formula: String,
    fastcgi_pass: String,
    /// `<prefix>/opt/<formula>`.
    opt_dir: PathBuf,
}

fn version_key(v: &str) -> (u32, u32) {
    let mut parts = v.split('.');
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor)
}

fn is_version_dir_name(name: &str) -> bool {
    let mut parts = name.split('.');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(a), Some(b), None) if !a.is_empty() && !b.is_empty()
            && a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit())
    )
}

/// The installed formula for `version` under `prefix`: `php@X.Y` when that keg exists,
/// otherwise `php` when the unversioned formula is that version.
fn formula_for(prefix: &std::path::Path, version: &str) -> Option<(String, PathBuf)> {
    let versioned = prefix.join("opt").join(format!("php@{version}"));
    if versioned.join("sbin/php-fpm").exists() {
        return Some((format!("php@{version}"), versioned));
    }
    let main = prefix.join("opt/php");
    let target = std::fs::canonicalize(&main).ok()?;
    (keg_php_version(&target.to_string_lossy()).as_deref() == Some(version) && main.join("sbin/php-fpm").exists())
        .then(|| ("php".to_string(), main))
}

/// Every Homebrew PHP with a php-fpm, newest first, one per version.
fn installed() -> Vec<Installed> {
    let mut found: Vec<Installed> = Vec::new();
    for prefix in brew::candidate_prefixes() {
        let Ok(entries) = std::fs::read_dir(prefix.join("etc/php")) else {
            continue;
        };
        for entry in entries.flatten() {
            let version = entry.file_name().to_string_lossy().to_string();
            if !is_version_dir_name(&version) || found.iter().any(|i| i.version == version) {
                continue;
            }
            let Some((formula, opt_dir)) = formula_for(&prefix, &version) else {
                continue;
            };
            let pool = std::fs::read_to_string(entry.path().join("php-fpm.d/www.conf")).unwrap_or_default();
            let listen = parse_listen(&pool).unwrap_or_else(|| "127.0.0.1:9000".to_string());
            found.push(Installed {
                version,
                formula,
                fastcgi_pass: fastcgi_pass_for_listen(&listen),
                opt_dir,
            });
        }
    }
    found.sort_by(|a, b| version_key(&b.version).cmp(&version_key(&a.version)));
    found
}

/// Whether anything accepts connections at `fastcgi_pass`.
fn reachable(fastcgi_pass: &str) -> bool {
    if let Some(socket) = fastcgi_pass.strip_prefix("unix:") {
        return std::os::unix::net::UnixStream::connect(socket).is_ok();
    }
    let addrs: Vec<SocketAddr> = fastcgi_pass.to_socket_addrs().map(|a| a.collect()).unwrap_or_default();
    addrs
        .iter()
        .any(|addr| TcpStream::connect_timeout(addr, Duration::from_millis(200)).is_ok())
}

fn port_of(fastcgi_pass: &str) -> Option<u16> {
    if fastcgi_pass.starts_with("unix:") {
        return None;
    }
    fastcgi_pass.rsplit_once(':')?.1.parse().ok()
}

/// Which of `installed` are running. A socket is the version's own; a TCP port may be
/// shared by several versions' configs, so the listening process's executable decides —
/// or, when it can't be read (another user's process), the port counts only for a version
/// that is the sole one configured for it.
fn running(installed: &[Installed]) -> Vec<Installed> {
    let listeners = crate::modules::processes::listening_ports().unwrap_or_default();
    installed
        .iter()
        .filter(|candidate| {
            if !reachable(&candidate.fastcgi_pass) {
                return false;
            }
            let Some(port) = port_of(&candidate.fastcgi_pass) else {
                return true;
            };
            let owners: Vec<String> = listeners
                .iter()
                .filter(|e| e.port == port)
                .filter_map(|e| e.pid)
                .filter_map(crate::modules::processes::exe_path)
                .filter_map(|exe| {
                    let exe = std::fs::canonicalize(&exe).map(|p| p.to_string_lossy().into_owned()).unwrap_or(exe);
                    keg_php_version(&exe)
                })
                .collect();
            if !owners.is_empty() {
                return owners.contains(&candidate.version);
            }
            installed.iter().filter(|i| i.fastcgi_pass == candidate.fastcgi_pass).count() == 1
        })
        .cloned()
        .collect()
}

fn as_version(i: &Installed) -> PhpFpmVersion {
    PhpFpmVersion {
        version: i.version.clone(),
        fastcgi_pass: i.fastcgi_pass.clone(),
    }
}

/// Every Homebrew PHP-FPM pool currently running, highest version first.
pub fn list_available_versions() -> Vec<PhpFpmVersion> {
    running(&installed()).iter().map(as_version).collect()
}

/// The highest running version.
pub fn detect_default() -> Option<PhpFpmVersion> {
    list_available_versions().into_iter().next()
}

/// Starts `candidate`'s pool with `brew services`, as the user, and waits for it to
/// listen. Refused while something else already holds its address — most often another
/// PHP version on the shared default port, which `brew services` would happily "start"
/// into a crash loop.
fn start(candidate: &Installed) -> Option<PhpFpmVersion> {
    if reachable(&candidate.fastcgi_pass) {
        return None;
    }
    brew::services("start", &candidate.formula).ok()?;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(8) {
        if reachable(&candidate.fastcgi_pass) {
            return Some(as_version(candidate));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    None
}

/// For a site that didn't pin a version, when nothing runs yet: starts the newest
/// installed PHP-FPM. `None` when none is installed or it wouldn't come up.
pub fn start_default() -> Option<PhpFpmVersion> {
    installed().first().and_then(start)
}

/// The running pool for `version` — started first if it is installed but stopped.
pub fn target_for_version(version: &str) -> Option<String> {
    let all = installed();
    if let Some(live) = running(&all).into_iter().find(|i| i.version == version) {
        return Some(live.fastcgi_pass);
    }
    let candidate = all.into_iter().find(|i| i.version == version)?;
    start(&candidate).map(|v| v.fastcgi_pass)
}

pub fn install_hint() -> String {
    match installed().first() {
        Some(newest) => format!(
            "PHP {} is installed but its PHP-FPM isn't running (it listens on {}) — run `brew services start {}`, then try again",
            newest.version,
            newest.fastcgi_pass.trim_start_matches("unix:"),
            newest.formula
        ),
        None if brew::find().is_none() => format!("PHP-FPM was not found. {}", brew::missing_message()),
        None => "PHP-FPM was not found — install it with `brew install php`, run `brew services start php`, then try again"
            .to_string(),
    }
}

/// Why a pinned version can't be used: not installed, or installed but unable to start —
/// usually because another version already holds the port they share by default.
pub fn missing_version_hint(version: &str) -> String {
    let all = installed();
    match all.iter().find(|i| i.version == version) {
        None => format!(
            "PHP {version} is not installed — install it with `brew install php@{version}`, or leave the version unset to use the default"
        ),
        Some(wanted) => {
            let sharing: Vec<Installed> = running(&all)
                .into_iter()
                .filter(|i| i.version != version && i.fastcgi_pass == wanted.fastcgi_pass)
                .collect();
            let blocker = sharing.first().map(|i| (i.version.clone(), i.formula.clone()));
            match blocker {
                Some((other, other_formula)) => format!(
                    "PHP {version}'s PHP-FPM can't start: PHP {other} already listens on {} — the address every Homebrew PHP uses by default. Give PHP {version} its own `listen =` in {}/etc/php/{version}/php-fpm.d/www.conf (e.g. 127.0.0.1:90{}), or `brew services stop {other_formula}`, then try again",
                    wanted.fastcgi_pass,
                    brew::prefix().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "/opt/homebrew".to_string()),
                    version.replace('.', ""),
                ),
                None => format!(
                    "PHP {version}'s PHP-FPM is not running and didn't start — run `brew services start {}` and check its log, or leave the version unset to use the default",
                    wanted.formula
                ),
            }
        }
    }
}

/// The PHP CLI matching a pinned version — the keg's own `bin/php`, since versioned
/// Homebrew PHPs aren't linked onto PATH — or `php` from PATH.
pub fn cli_binary(version: Option<&str>) -> String {
    version
        .map(str::trim)
        .and_then(|v| installed().into_iter().find(|i| i.version == v))
        .map(|i| i.opt_dir.join("bin/php"))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "php".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_major_dot_minor_directories_are_versions() {
        assert!(is_version_dir_name("8.3"));
        assert!(is_version_dir_name("7.4"));
        assert!(!is_version_dir_name("8"));
        assert!(!is_version_dir_name("8.3.1"));
        assert!(!is_version_dir_name("pear"));
    }

    #[test]
    fn tcp_ports_are_read_and_sockets_have_none() {
        assert_eq!(port_of("127.0.0.1:9000"), Some(9000));
        assert_eq!(port_of("unix:/tmp/php.sock"), None);
    }
}
