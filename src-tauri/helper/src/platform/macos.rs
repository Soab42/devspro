//! macOS. The nginx and Apache reloads are the shared Unix code (systemctl is simply
//! absent, so both fall through to `nginx -s reload` / `apachectl -k graceful`); the rest
//! is macOS's own: the System keychain instead of update-ca-certificates, launchd instead
//! of systemd, `_www` instead of `www-data`, and an update that swaps the `.app` bundle.
//!
//! Homebrew is deliberately absent: it refuses to run as root, so the app installs and
//! starts Homebrew packages itself, as the user, and never sends them here.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::OpResult;

pub use super::unix::{
    clear_delivery_optimization_cache, clear_windows_temp, clear_windows_update_cache, reload_apache,
    reload_nginx, remove_system_crash_dumps,
};

fn failed(message: String) -> OpResult {
    OpResult { success: false, message }
}

fn output_text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    )
}

/// The System keychain, marked trusted for every use (`-r trustRoot`), which is what
/// Safari, Chrome and every Security.framework client read. `-d` writes admin trust
/// settings, which is why this runs here, as root. Firefox keeps its own NSS store,
/// imported into with Homebrew's `certutil` (`brew install nss`) when the app found one.
///
/// An already-trusted copy is replaced rather than duplicated: the old one, found by
/// its common name, is deleted first, so a regenerated CA doesn't leave a stale twin
/// that still verifies the old certificates.
pub fn install_root_ca(cert_path: &str, nss_db_paths: &[String]) -> OpResult {
    const KEYCHAIN: &str = "/Library/Keychains/System.keychain";
    if let Some(name) = cert_common_name(cert_path) {
        // Several runs may have left several copies; delete until none is found.
        for _ in 0..8 {
            match Command::new("security")
                .args(["delete-certificate", "-c", &name, KEYCHAIN])
                .output()
            {
                Ok(out) if out.status.success() => continue,
                _ => break,
            }
        }
    }

    let (os_store_ok, mut message) = match Command::new("security")
        .args(["add-trusted-cert", "-d", "-r", "trustRoot", "-k", KEYCHAIN, cert_path])
        .output()
    {
        Ok(out) if out.status.success() => (true, "installed into the System keychain as a trusted root".to_string()),
        Ok(out) => (false, format!("security add-trusted-cert failed: {}", output_text(&out))),
        Err(e) => (false, format!("failed to run security: {e}")),
    };

    for nss_db in nss_db_paths {
        match find_certutil() {
            None => {
                message.push_str("; certutil not found, skipped Firefox's store (install it with `brew install nss`)");
                break;
            }
            Some(certutil) => match Command::new(&certutil)
                .args(["-d", nss_db, "-A", "-t", "C,,", "-n", "DevsPro Local CA", "-i", cert_path])
                .output()
            {
                Ok(out) if out.status.success() => message.push_str(&format!("; imported into {nss_db}")),
                Ok(out) => message.push_str(&format!("; NSS import into {nss_db} failed: {}", output_text(&out))),
                Err(e) => message.push_str(&format!("; NSS import into {nss_db} failed: {e}")),
            },
        }
    }

    OpResult {
        success: os_store_ok,
        message,
    }
}

/// `osascript`'s `do shell script` runs with a bare PATH, so Homebrew's certutil is
/// looked for where Homebrew puts it on Apple Silicon and on Intel.
fn find_certutil() -> Option<PathBuf> {
    [
        "/opt/homebrew/bin/certutil",
        "/opt/homebrew/opt/nss/bin/certutil",
        "/usr/local/bin/certutil",
        "/usr/local/opt/nss/bin/certutil",
        "/opt/local/bin/certutil",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

/// The CN of a PEM certificate, through `openssl` (LibreSSL ships with macOS).
fn cert_common_name(cert_path: &str) -> Option<String> {
    let out = Command::new("/usr/bin/openssl")
        .args(["x509", "-noout", "-subject", "-nameopt", "multiline", "-in", cert_path])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_common_name(&String::from_utf8_lossy(&out.stdout))
}

/// `-nameopt multiline` prints one `    commonName = X` line per attribute.
fn parse_common_name(subject: &str) -> Option<String> {
    subject.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "commonName").then(|| value.trim().to_string()).filter(|v| !v.is_empty())
    })
}

/// Homebrew must not run as root, and macOS has no system package manager the app
/// could ask for: every install happens unelevated, in the app.
pub fn install_package(
    manager: &str,
    _packages: &[String],
    _pinned: &std::collections::BTreeMap<String, String>,
) -> OpResult {
    failed(format!(
        "{manager} packages are not installed as administrator on macOS — refusing (Homebrew installs run as you)"
    ))
}

/// The web server runs as `_www` when it is macOS's own Apache; Homebrew's nginx and
/// php-fpm run as the user, who already owns the project. Group-writable by `_www`
/// covers both.
pub fn fix_laravel_permissions(project_path: &str) -> OpResult {
    let mut messages = Vec::new();
    let mut ok = true;
    for dir in [
        format!("{project_path}/storage"),
        format!("{project_path}/bootstrap/cache"),
    ] {
        if !Path::new(&dir).is_dir() {
            messages.push(format!("{dir} does not exist, skipped"));
            continue;
        }
        let chgrp = Command::new("/usr/bin/chgrp").args(["-R", "_www", &dir]).output();
        let chmod = Command::new("/bin/chmod").args(["-R", "775", &dir]).output();
        match (chgrp, chmod) {
            (Ok(a), Ok(b)) if a.status.success() && b.status.success() => {
                messages.push(format!("{dir}: group=_www, mode=775"))
            }
            (a, b) => {
                ok = false;
                let describe = |r: io::Result<Output>| match r {
                    Ok(o) if o.status.success() => String::new(),
                    Ok(o) => output_text(&o),
                    Err(e) => e.to_string(),
                };
                messages.push(format!("{dir}: failed ({}{})", describe(a), describe(b)));
            }
        }
    }
    OpResult {
        success: ok,
        message: messages.join("; "),
    }
}

/// Where a launchd job's property list lives when it isn't loaded yet: third-party
/// daemons in /Library, Apple's own (e.g. `org.apache.httpd`) in /System/Library.
fn daemon_plist(label: &str) -> Option<PathBuf> {
    ["/Library/LaunchDaemons", "/System/Library/LaunchDaemons"]
        .iter()
        .map(|dir| Path::new(dir).join(format!("{label}.plist")))
        .find(|p| p.is_file())
}

fn launchctl(args: &[&str]) -> io::Result<Output> {
    Command::new("/bin/launchctl").args(args).output()
}

/// `unit` is a launchd label in the system domain. Start: `kickstart` a loaded job, or
/// enable and `bootstrap` it from its plist first. Stop: `bootout`, which also keeps a
/// KeepAlive job from being restarted at once — what `apachectl stop` itself does.
pub fn service_control(action: &str, unit: &str) -> OpResult {
    let target = format!("system/{unit}");
    match action {
        "start" => {
            if matches!(launchctl(&["kickstart", &target]), Ok(o) if o.status.success()) {
                return OpResult {
                    success: true,
                    message: format!("started {unit}"),
                };
            }
            let Some(plist) = daemon_plist(unit) else {
                return failed(format!("{unit} is not a launchd daemon on this Mac"));
            };
            let plist = plist.to_string_lossy().into_owned();
            let _ = launchctl(&["enable", &target]);
            let boot = launchctl(&["bootstrap", "system", &plist]);
            // Bootstrapping a RunAtLoad job starts it; kickstart covers one that isn't.
            let kick = launchctl(&["kickstart", &target]);
            match (boot, kick) {
                (_, Ok(k)) if k.status.success() => OpResult {
                    success: true,
                    message: format!("started {unit}"),
                },
                (Ok(b), Ok(k)) => failed(format!("could not start {unit}: {} {}", output_text(&b), output_text(&k))),
                (Err(e), _) | (_, Err(e)) => failed(format!("failed to run launchctl: {e}")),
            }
        }
        "stop" => match launchctl(&["bootout", &target]) {
            Ok(o) if o.status.success() => OpResult {
                success: true,
                message: format!("stopped {unit}"),
            },
            // 3 / 113: "No such process" / "Could not find service" — already stopped.
            Ok(o) if matches!(o.status.code(), Some(3) | Some(113)) => OpResult {
                success: true,
                message: format!("{unit} was not running"),
            },
            Ok(o) => failed(format!("launchctl bootout {target} failed: {}", output_text(&o))),
            Err(e) => failed(format!("failed to run launchctl: {e}")),
        },
        other => failed(format!("unsupported service action: {other}")),
    }
}

/// `purge` flushes the disk cache — the nearest macOS has to Linux's drop_caches.
pub fn drop_caches() -> OpResult {
    match Command::new("/usr/sbin/purge").output() {
        Ok(o) if o.status.success() => OpResult {
            success: true,
            message: "purged the disk cache".to_string(),
        },
        Ok(o) => failed(format!("purge failed: {}", output_text(&o))),
        Err(e) => failed(format!("failed to run purge: {e}")),
    }
}

/// macOS manages its swap files itself; there is no swapoff to ask it with.
pub fn reclaim_swap() -> OpResult {
    failed("reclaiming swap is not supported on macOS — the system manages its swap files itself".to_string())
}

/// After the hosts file changes: the resolver caches answers, including "no such
/// name", so a site just added would otherwise not resolve for a while.
pub fn after_hosts_write() {
    let _ = Command::new("/usr/bin/dscacheutil").arg("-flushcache").output();
    let _ = Command::new("/usr/bin/killall").args(["-HUP", "mDNSResponder"]).output();
}

/// Root-only (`/var/db` is root:wheel 755), on the same volume as /Applications.
const UPDATE_STAGING_DIR: &str = "/var/db/devspro-update";

/// The `.app` this helper ships inside: it sits at `X.app/Contents/MacOS/ldm-helper`.
fn own_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("could not find the helper's own path: {e}"))?;
    bundle_of(&exe).ok_or_else(|| format!("{} is not inside an .app bundle — refusing", exe.display()))
}

fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app";
    is_bundle.then(|| bundle.to_path_buf())
}

/// A fresh root-only directory for this update; an earlier one is cleared first.
fn fresh_staging_dir() -> io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = PathBuf::from(UPDATE_STAGING_DIR);
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(io::Error::other(format!("{} is not a directory", dir.display())))
        }
        Ok(_) => fs::remove_dir_all(&dir)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

/// Finds the one `.app` at the top of the unpacked archive — what Tauri's updater
/// artifact (`DevsPro.app.tar.gz`) holds.
fn unpacked_app(dir: &Path) -> Result<PathBuf, String> {
    let apps: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("could not read the unpacked update: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "app") && p.join("Contents/MacOS").is_dir())
        .collect();
    match apps.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err("the update holds no .app — refusing".to_string()),
        _ => Err("the update holds more than one .app — refusing".to_string()),
    }
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    match Command::new(program).args(args).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!("{program} {} failed: {}", args.join(" "), output_text(&o))),
        Err(e) => Err(format!("failed to run {program}: {e}")),
    }
}

/// Replaces the installed `.app` with the verified update. `bytes` is the
/// `.app.tar.gz` `main.rs` checked the signature and version of; it is written to a
/// root-only folder and unpacked there, so nothing can change it in between.
///
/// The new bundle is copied next to the old one with `ditto` (which keeps the code
/// signature, symlinks and extended attributes), given the old one's owner, and then
/// swapped in by two renames in the same folder, so a failure at any point leaves the
/// old app in place. The app restarts itself once this returns.
pub fn install_update(kind: &str, bytes: &[u8]) -> OpResult {
    if kind != "app" {
        return failed(format!("a .{kind} update is not installable on macOS — refusing"));
    }
    let bundle = match own_bundle() {
        Ok(b) => b,
        Err(message) => return failed(message),
    };
    let result = (|| -> Result<(), String> {
        let staging = fresh_staging_dir().map_err(|e| format!("could not prepare {UPDATE_STAGING_DIR}: {e}"))?;
        let archive = staging.join("update.app.tar.gz");
        fs::write(&archive, bytes).map_err(|e| format!("could not stage the update: {e}"))?;
        let unpack = staging.join("unpacked");
        fs::create_dir(&unpack).map_err(|e| format!("could not stage the update: {e}"))?;
        run(
            "/usr/bin/tar",
            &["-xzf", &archive.to_string_lossy(), "-C", &unpack.to_string_lossy()],
        )?;
        let new_app = unpacked_app(&unpack)?;

        let parent = bundle.parent().ok_or("the app has no parent folder")?;
        let name = bundle.file_name().ok_or("the app has no name")?.to_string_lossy().into_owned();
        let incoming = parent.join(format!(".{name}.update"));
        let outgoing = parent.join(format!(".{name}.old"));
        for leftover in [&incoming, &outgoing] {
            if fs::symlink_metadata(leftover).is_ok() {
                fs::remove_dir_all(leftover).map_err(|e| format!("could not clear {}: {e}", leftover.display()))?;
            }
        }
        run("/usr/bin/ditto", &[&new_app.to_string_lossy(), &incoming.to_string_lossy()])?;
        // A browser download never reaches here, but don't let a quarantine flag that
        // somehow came along make Gatekeeper stop the updated app.
        let _ = Command::new("/usr/bin/xattr")
            .args(["-dr", "com.apple.quarantine", &incoming.to_string_lossy()])
            .output();
        {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::metadata(&bundle).map_err(|e| format!("could not read {}: {e}", bundle.display()))?;
            let owner = format!("{}:{}", meta.uid(), meta.gid());
            run("/usr/sbin/chown", &["-R", &owner, &incoming.to_string_lossy()])?;
        }
        fs::rename(&bundle, &outgoing).map_err(|e| format!("could not move the old app aside: {e}"))?;
        if let Err(e) = fs::rename(&incoming, &bundle) {
            let _ = fs::rename(&outgoing, &bundle);
            return Err(format!("could not move the new app into place: {e}"));
        }
        let _ = fs::remove_dir_all(&outgoing);
        let _ = fs::remove_dir_all(&staging);
        // Tell Launch Services the bundle changed, so Finder and the Dock show the new one.
        let _ = Command::new(
            "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister",
        )
        .args(["-f", &bundle.to_string_lossy()])
        .output();
        Ok(())
    })();
    match result {
        Ok(()) => OpResult {
            success: true,
            message: "installed the DevsPro update".to_string(),
        },
        Err(message) => {
            let _ = fs::remove_dir_all(UPDATE_STAGING_DIR);
            failed(message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundle_is_three_levels_up_from_the_helper() {
        assert_eq!(
            bundle_of(Path::new("/Applications/DevsPro.app/Contents/MacOS/ldm-helper")),
            Some(PathBuf::from("/Applications/DevsPro.app"))
        );
        assert_eq!(bundle_of(Path::new("/usr/local/bin/ldm-helper")), None);
        assert_eq!(bundle_of(Path::new("/tmp/x/Contents/MacOS/ldm-helper")), None);
    }

    #[test]
    fn the_common_name_is_read_from_multiline_output() {
        let subject = "subject= \n    organizationName          = DevsPro\n    commonName                = DevsPro Local CA\n";
        assert_eq!(parse_common_name(subject).as_deref(), Some("DevsPro Local CA"));
        assert_eq!(parse_common_name("subject= \n    organizationName = X\n"), None);
    }

    #[test]
    fn only_app_archives_install_here() {
        let r = install_update("deb", b"!<arch>");
        assert!(!r.success);
        assert!(r.message.contains("refusing"), "{}", r.message);
    }
}
