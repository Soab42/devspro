// Deliberately has zero dependency on the main app crate — this binary is the one thing
// that runs elevated, so it stays small and independently auditable. Its manifest schema
// is a plain copy of `elevate::Operation` in the main crate, kept in sync by hand.
mod platform;

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum Operation {
    Ping,
    WriteFile { path: String, contents: String },
    RemoveFile { path: String },
    WriteHostsFile { contents: String },
    SyncMarkedBlock {
        file_path: String,
        marker_begin: String,
        marker_end: String,
        block_lines: Vec<String>,
    },
    RemoveMarkedBlock {
        file_path: String,
        marker_begin: String,
        marker_end: String,
    },
    EnsureNginxConfDInclude { conf_d_dir: String, sites_glob: String },
    EnsureIncludeInHttpBlock {
        config_path: String,
        marker_begin: String,
        marker_end: String,
        include_line: String,
    },
    RunNginxTest {
        binary_path: String,
        prefix: Option<String>,
    },
    ReloadNginx {
        binary_path: String,
        prefix: Option<String>,
    },
    EnsureApacheConfDInclude { conf_d_dir: String, include_path: String },
    RunApacheTest {
        binary_path: String,
        server_root: Option<String>,
    },
    ReloadApache {
        binary_path: String,
        pid_file: Option<String>,
    },
    InstallRootCa {
        cert_path: String,
        nss_db_paths: Vec<String>,
    },
    InstallPackage {
        manager: String,
        packages: Vec<String>,
        /// Package → exact version. Absent from manifests that pin nothing.
        #[serde(default)]
        pinned: std::collections::BTreeMap<String, String>,
    },
    FixLaravelPermissions { project_path: String },
    ServiceControl { action: String, unit: String },
    DropCaches,
    ReclaimSwap,
    AptClean,
    VacuumJournal { max_bytes: u64 },
    RemoveSnapRevision { name: String, revision: String },
    ClearWindowsTemp,
    ClearWindowsUpdateCache,
    ClearDeliveryOptimizationCache,
    RemoveSystemCrashDumps,
    InstallUpdate { package_path: String, signature: String },
}

#[derive(Debug, Deserialize)]
struct Manifest {
    allowed_write_prefix: String,
    operations: Vec<Operation>,
}

#[derive(Debug, Serialize)]
struct OpResult {
    success: bool,
    message: String,
}

fn is_within_prefix(prefix: &str, path: &str) -> bool {
    if prefix.is_empty() || path.contains("..") {
        return false;
    }
    Path::new(path).starts_with(Path::new(prefix))
}

/// Writes via a scratch file in the same directory and renames over the target, so a
/// reader never sees a half-written `/etc/hosts` or nginx.conf.
///
/// The scratch name is unique per *process*, not per call — which is sound only because a
/// manifest's operations are applied strictly one at a time (see `main`), and each helper
/// invocation is its own process. Two concurrent calls within one process would stage
/// through the same path and rename over each other; the tests below have to give every
/// case its own directory for exactly that reason.
fn atomic_write(path: &Path, contents: &str) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = dir.join(format!(".devspro-tmp-{}", std::process::id()));
    fs::write(&tmp_path, contents)?;
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(&tmp_path, meta.permissions());
        // The replacement is created by root; give it the original's owner, or a
        // user-owned config (Homebrew's httpd.conf or nginx.conf on macOS) would
        // come back root-owned and stop being editable — or readable — by the
        // server running as that user. Files under /etc are root's already.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let _ = std::os::unix::fs::chown(&tmp_path, Some(meta.uid()), Some(meta.gid()));
        }
    }
    fs::rename(&tmp_path, path)
}

/// Gives an existing file new contents, the way that suits it on this OS.
///
/// On Windows the hosts file is written in place (see `write_in_place`), because
/// replacing it by rename fails with "Access is denied" whenever another program
/// — Laragon, an antivirus, the DNS client — holds it open, even for an admin.
/// Everything else, and every file on Unix, keeps the atomic temp-file-and-rename.
fn replace_file(path: &Path, contents: &str) -> io::Result<()> {
    #[cfg(windows)]
    if is_hosts_file(path) {
        return write_in_place(path, contents, Some(&path.with_file_name("hosts.devspro.bak")));
    }
    atomic_write(path, contents)
}

/// Whether `path` names this machine's hosts file. Windows paths compare without
/// regard to case: the app spells it `C:\WINDOWS\System32\…`, `GetSystemDirectoryW`
/// may say `C:\Windows\system32\…`.
#[cfg(windows)]
fn is_hosts_file(path: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    norm(path) == norm(&hosts_path())
}

/// Overwrites an existing file through a handle on the file itself, instead of
/// renaming a new one over it. A rename needs DELETE access on the target, which
/// Windows refuses while any other process has it open without delete sharing; a
/// plain write only needs the open to be shareable for writing.
///
/// The old contents are kept twice over: in `backup` on disk when given (best
/// effort — a failed backup doesn't block the write), and in memory, put back if
/// the write fails partway, so the file is never left truncated. A sharing
/// violation or access denial is retried briefly, since an antivirus scan or a
/// tool re-reading the file holds it only for a moment.
#[cfg(windows)]
fn write_in_place(path: &Path, contents: &str, backup: Option<&Path>) -> io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};

    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ATTEMPTS: u32 = 4;

    let original = fs::read(path)?;
    if let Some(backup) = backup {
        let _ = fs::write(backup, &original);
    }

    let mut attempt = 1;
    let mut file = loop {
        match fs::OpenOptions::new().write(true).open(path) {
            Ok(f) => break f,
            Err(e)
                if attempt < ATTEMPTS
                    && matches!(e.raw_os_error(), Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)) =>
            {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(e) => return Err(e),
        }
    };

    let write = |file: &mut fs::File, bytes: &[u8]| -> io::Result<()> {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(bytes)?;
        file.set_len(bytes.len() as u64)?;
        file.sync_all()
    };
    if let Err(e) = write(&mut file, contents.as_bytes()) {
        let _ = write(&mut file, &original);
        return Err(e);
    }
    Ok(())
}

/// A failed write to the hosts file, in words the user can act on. Windows
/// reports a read-only file, a file another program won't share and one Windows
/// Security blocked all as bare OS error codes.
fn hosts_write_error(path: &Path, e: &io::Error) -> String {
    let shown = path.display();
    #[cfg(windows)]
    match e.raw_os_error() {
        // ERROR_ACCESS_DENIED: what's left once the elevated write is retried.
        Some(5) => {
            return format!(
                "Windows denied the write to {shown} even with administrator rights. It is \
                 usually marked read-only, locked by a program that manages it (such as \
                 Laragon or a \"hosts lock\" tool), or protected by security software — \
                 check its Properties, close that program, or allow the change and try again"
            )
        }
        // ERROR_SHARING_VIOLATION
        Some(32) => {
            return format!(
                "{shown} is in use by another program that won't let it be changed — close \
                 programs that manage the hosts file (such as Laragon) and try again"
            )
        }
        // ERROR_VIRUS_INFECTED: Microsoft Defender blocks hosts edits it deems a
        // hijack (e.g. redirecting a well-known domain).
        Some(225) => {
            return format!(
                "Windows Security blocked the write to {shown} (it flags some hosts entries as a hijack) — allow it under Protection history and try again"
            )
        }
        _ => {}
    }
    format!("failed to write {shown}: {e}")
}

/// Whether `path` is the hosts file, on any OS — for picking error wording.
fn names_hosts_file(path: &Path) -> bool {
    #[cfg(windows)]
    return is_hosts_file(path);
    #[cfg(not(windows))]
    return path == hosts_path();
}

/// A failed write to `path`: worded for the hosts file when it is one.
fn write_error(path: &Path, e: &io::Error) -> String {
    if names_hosts_file(path) {
        hosts_write_error(path, e)
    } else {
        format!("failed to write {}: {e}", path.display())
    }
}

fn write_file_checked(allowed_prefix: &str, path: &str, contents: &str) -> OpResult {
    if !is_within_prefix(allowed_prefix, path) {
        return OpResult {
            success: false,
            message: format!("{path} is outside the allowed prefix ({allowed_prefix}) — refusing to write"),
        };
    }
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            return OpResult {
                success: false,
                message: format!("failed to create parent dir for {path}: {e}"),
            };
        }
    }
    match fs::write(p, contents) {
        Ok(()) => OpResult {
            success: true,
            message: format!("wrote {path}"),
        },
        Err(e) => OpResult {
            success: false,
            message: format!("failed to write {path}: {e}"),
        },
    }
}

#[cfg(not(windows))]
fn hosts_path() -> PathBuf {
    PathBuf::from("/etc/hosts")
}

/// `<system dir>\drivers\etc\hosts`. The system directory comes from
/// `GetSystemDirectoryW` rather than `%SystemRoot%`: this process runs elevated,
/// so where it writes must not depend on an environment the caller could shape.
#[cfg(windows)]
fn hosts_path() -> PathBuf {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }

    let mut buf = [0u16; 260];
    // SAFETY: `buf` is a writable buffer of exactly the length passed in.
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let system_dir = if len > 0 && len < buf.len() {
        PathBuf::from(OsString::from_wide(&buf[..len]))
    } else {
        PathBuf::from(r"C:\Windows\System32")
    };
    system_dir.join(r"drivers\etc\hosts")
}

/// Whether any uncommented line maps something to `localhost`.
fn defines_localhost(contents: &str) -> bool {
    contents
        .lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .any(|l| l.split_whitespace().skip(1).any(|h| h.eq_ignore_ascii_case("localhost")))
}

/// Contents without a `localhost` line are refused: nothing legitimate the app
/// does removes it, and losing it breaks far more than the app.
#[cfg(not(windows))]
fn check_localhost(_path: &Path, contents: &str) -> Result<(), String> {
    if defines_localhost(contents) {
        Ok(())
    } else {
        Err("new hosts contents have no localhost entry — refusing to write".to_string())
    }
}

/// Windows resolves localhost itself and ships a hosts file with the localhost
/// lines commented out, so an entry cannot be required. What is refused instead
/// is dropping one the file currently has.
#[cfg(windows)]
fn check_localhost(path: &Path, contents: &str) -> Result<(), String> {
    let current = fs::read_to_string(path)
        .map_err(|e| format!("could not read {}: {e}", path.display()))?;
    if defines_localhost(&current) && !defines_localhost(contents) {
        return Err("new hosts contents drop the existing localhost entry — refusing to write".to_string());
    }
    Ok(())
}

/// Windows-only obstacles that would otherwise surface as a bare "Access is denied".
#[cfg(windows)]
fn check_writable(path: &Path) -> Result<(), String> {
    match fs::metadata(path) {
        Ok(meta) if meta.permissions().readonly() => Err(format!(
            "{} is marked read-only (some tools do this to lock it) — clear \"Read-only\" in its Properties and try again",
            path.display()
        )),
        _ => Ok(()),
    }
}

#[cfg(not(windows))]
fn check_writable(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Replaces the hosts file wholesale. The path is fixed here rather than taken
/// from the manifest. On Unix the write is atomic (temp file + rename, mode
/// preserved); on Windows it is in place with a rollback (see `replace_file`),
/// so either way a failed write cannot leave a truncated hosts file. See
/// `check_localhost` for the per-OS localhost rule.
fn write_hosts_file(contents: &str) -> OpResult {
    let path = hosts_path();
    let shown = path.display();
    if !path.is_file() {
        return OpResult {
            success: false,
            message: format!("{shown} does not exist — refusing to create it"),
        };
    }
    if let Err(message) = check_localhost(&path, contents).and_then(|()| check_writable(&path)) {
        return OpResult { success: false, message };
    }
    match replace_file(&path, contents) {
        Ok(()) => OpResult {
            success: true,
            message: format!("wrote {shown}"),
        },
        Err(e) => OpResult {
            success: false,
            message: hosts_write_error(&path, &e),
        },
    }
}

fn remove_file_checked(allowed_prefix: &str, path: &str) -> OpResult {
    if !is_within_prefix(allowed_prefix, path) {
        return OpResult {
            success: false,
            message: format!("{path} is outside the allowed prefix ({allowed_prefix}) — refusing to remove"),
        };
    }
    match fs::remove_file(path) {
        Ok(()) => OpResult {
            success: true,
            message: format!("removed {path}"),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => OpResult {
            success: true,
            message: format!("{path} already absent"),
        },
        Err(e) => OpResult {
            success: false,
            message: format!("failed to remove {path}: {e}"),
        },
    }
}

/// The line ending to write marked-block edits with. Windows files (the hosts
/// file above all) are usually CRLF; `lines()` strips the `\r`, so without this
/// a sync would quietly convert the whole file to LF.
#[cfg(windows)]
fn line_ending(original: &str) -> &'static str {
    if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

#[cfg(not(windows))]
fn line_ending(_original: &str) -> &'static str {
    "\n"
}

fn sync_marked_block(file_path: &str, marker_begin: &str, marker_end: &str, block_lines: &[String]) -> OpResult {
    let path = Path::new(file_path);
    let original = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            return OpResult {
                success: false,
                message: format!("could not read {file_path}: {e}"),
            }
        }
    };

    let nl = line_ending(&original);
    let mut new_block = String::new();
    new_block.push_str(marker_begin);
    new_block.push_str(nl);
    for line in block_lines {
        new_block.push_str(line);
        new_block.push_str(nl);
    }
    new_block.push_str(marker_end);
    new_block.push_str(nl);

    let lines: Vec<&str> = original.lines().collect();
    let begin_idx = lines.iter().position(|l| l.trim() == marker_begin.trim());
    let end_idx = lines.iter().position(|l| l.trim() == marker_end.trim());

    let new_content = match (begin_idx, end_idx) {
        (Some(b), Some(e)) if e >= b => {
            let mut out = String::new();
            for l in &lines[..b] {
                out.push_str(l);
                out.push_str(nl);
            }
            out.push_str(&new_block);
            for l in &lines[e + 1..] {
                out.push_str(l);
                out.push_str(nl);
            }
            out
        }
        _ => {
            let mut out = original.clone();
            if !out.ends_with('\n') {
                out.push_str(nl);
            }
            out.push_str(nl);
            out.push_str(&new_block);
            out
        }
    };

    if names_hosts_file(path) {
        if let Err(message) = check_writable(path) {
            return OpResult { success: false, message };
        }
    }
    match replace_file(path, &new_content) {
        Ok(()) => OpResult {
            success: true,
            message: format!("synced marked block in {file_path}"),
        },
        Err(e) => OpResult {
            success: false,
            message: write_error(path, &e),
        },
    }
}

fn remove_marked_block(file_path: &str, marker_begin: &str, marker_end: &str) -> OpResult {
    let path = Path::new(file_path);
    let original = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            return OpResult {
                success: false,
                message: format!("could not read {file_path}: {e}"),
            }
        }
    };

    let nl = line_ending(&original);
    let lines: Vec<&str> = original.lines().collect();
    let begin_idx = lines.iter().position(|l| l.trim() == marker_begin.trim());
    let end_idx = lines.iter().position(|l| l.trim() == marker_end.trim());

    let (b, e) = match (begin_idx, end_idx) {
        (Some(b), Some(e)) if e >= b => (b, e),
        _ => {
            return OpResult {
                success: true,
                message: format!("no marked block found in {file_path}, nothing to remove"),
            }
        }
    };

    let mut out = String::new();
    for l in lines.iter().take(b) {
        out.push_str(l);
        out.push_str(nl);
    }
    for l in lines.iter().skip(e + 1) {
        out.push_str(l);
        out.push_str(nl);
    }

    if names_hosts_file(path) {
        if let Err(message) = check_writable(path) {
            return OpResult { success: false, message };
        }
    }
    match replace_file(path, &out) {
        Ok(()) => OpResult {
            success: true,
            message: format!("removed marked block from {file_path}"),
        },
        Err(err) => OpResult {
            success: false,
            message: write_error(path, &err),
        },
    }
}

/// Quoted: macOS keeps app data under `~/Library/Application Support/`, and unquoted
/// that space splits the glob into two arguments and fails `nginx -t`. Inside quotes
/// nginx still reads `\` as an escape, so it and `"` are escaped too.
fn confd_include_line(sites_glob: &str) -> String {
    let escaped = sites_glob.replace('\\', "\\\\").replace('"', "\\\"");
    format!("include \"{escaped}\";\n")
}

fn ensure_nginx_confd_include(conf_d_dir: &str, sites_glob: &str) -> OpResult {
    let dir = Path::new(conf_d_dir);
    if !dir.is_dir() {
        return OpResult {
            success: false,
            message: format!("{conf_d_dir} is not a directory"),
        };
    }
    let dest = dir.join("devspro.conf");
    let contents = confd_include_line(sites_glob);
    match fs::write(&dest, contents) {
        Ok(()) => OpResult {
            success: true,
            message: format!("wrote {}", dest.display()),
        },
        Err(e) => OpResult {
            success: false,
            message: format!("failed to write {}: {e}", dest.display()),
        },
    }
}

/// Apache's counterpart of `confd_include_line`. Apache unescapes `\\` and `\"` inside a
/// quoted argument exactly as nginx does, so the same escaping keeps a path with a space
/// or a quote one argument.
fn apache_include_line(include_path: &str) -> String {
    let escaped = include_path.replace('\\', "\\\\").replace('"', "\\\"");
    format!("Include \"{escaped}\"\n")
}

/// Writes exactly one file, `devspro.conf`, into the drop-in directory the distribution's
/// Apache already includes (`conf.d` on RHEL/Fedora, `conf-enabled` on Debian/Ubuntu,
/// `other` for macOS's bundled Apache). Like the nginx drop-in, the file name is fixed
/// here rather than sent, and the main config is never touched.
fn ensure_apache_confd_include(conf_d_dir: &str, include_path: &str) -> OpResult {
    let dir = Path::new(conf_d_dir);
    if !dir.is_dir() {
        return OpResult {
            success: false,
            message: format!("{conf_d_dir} is not a directory"),
        };
    }
    let dest = dir.join("devspro.conf");
    match fs::write(&dest, apache_include_line(include_path)) {
        Ok(()) => OpResult {
            success: true,
            message: format!("wrote {}", dest.display()),
        },
        Err(e) => OpResult {
            success: false,
            message: format!("failed to write {}: {e}", dest.display()),
        },
    }
}

/// `-t` on whatever the caller resolved as Apache's entry point: `apachectl`/`apache2ctl`
/// on Unix, where the control script supplies the environment Debian's `apache2` cannot
/// start without, and `httpd.exe` on Windows, with `-d` naming the install directory its
/// relative paths hang off.
fn run_apache_test(binary_path: &str, server_root: Option<&str>) -> OpResult {
    let mut command = Command::new(binary_path);
    if let Some(root) = server_root {
        command.args(["-d", root]);
    }
    match command.arg("-t").output() {
        Ok(out) => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            OpResult {
                success: out.status.success(),
                message: combined.trim().to_string(),
            }
        }
        Err(e) => OpResult {
            success: false,
            message: format!("failed to run `{binary_path} -t`: {e}"),
        },
    }
}

/// Splices one marker-wrapped `include` line in immediately after the line that opens
/// `http{}`, replacing the block in place if it's already there.
///
/// Where it goes is the whole reason this exists rather than reusing `sync_marked_block`:
/// that one appends to the end of the file when the markers are absent, which for
/// nginx.conf means *after* `http{}` closes — where an `include` of `server{}` blocks is a
/// syntax error. `sites` on Linux avoids the problem entirely by dropping a file into
/// `conf.d`, but the stock Windows nginx has no such directory and includes nothing.
///
/// Finding `http{}` by scanning for the opening line is enough for a real nginx.conf: the
/// directive is `http` followed by `{`, at most one per file, and never inside a comment
/// in any distribution's shipped config. A file with no `http` block at all is reported as
/// an error rather than guessed at, since inserting anywhere else would produce a config
/// that fails `nginx -t` with a message pointing at our own line.
fn ensure_include_in_http_block(
    config_path: &str,
    marker_begin: &str,
    marker_end: &str,
    include_line: &str,
) -> OpResult {
    let path = Path::new(config_path);
    let original = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            return OpResult {
                success: false,
                message: format!("could not read {config_path}: {e}"),
            }
        }
    };

    let block = format!("{marker_begin}\n{include_line}\n{marker_end}\n");
    let lines: Vec<&str> = original.lines().collect();
    let begin_idx = lines.iter().position(|l| l.trim() == marker_begin.trim());
    let end_idx = lines.iter().position(|l| l.trim() == marker_end.trim());

    let (before, after) = match (begin_idx, end_idx) {
        // Already present — replace exactly the marked span, leaving it where it is.
        (Some(b), Some(e)) if e >= b => (&lines[..b], &lines[e + 1..]),
        _ => match lines.iter().position(is_http_block_opening) {
            Some(http) => (&lines[..=http], &lines[http + 1..]),
            None => {
                return OpResult {
                    success: false,
                    message: format!(
                        "{config_path} has no `http {{` block to add the include to — this nginx \
                         configuration doesn't use the standard layout, so automatic site setup \
                         isn't supported for it"
                    ),
                }
            }
        },
    };

    let mut out = String::new();
    for line in before {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&block);
    for line in after {
        out.push_str(line);
        out.push('\n');
    }

    match atomic_write(path, &out) {
        Ok(()) => OpResult {
            success: true,
            message: format!("ensured DevsPro include inside http{{}} in {config_path}"),
        },
        Err(e) => OpResult {
            success: false,
            message: format!("failed to write {config_path}: {e}"),
        },
    }
}

/// The line that opens nginx's `http` block: the bare directive, then `{` either on the
/// same line or (legally, if unusually) alone on the next one. A commented-out `http {`
/// must not count, or the include lands inside a comment and silently does nothing.
fn is_http_block_opening(line: &&str) -> bool {
    let trimmed = line.trim();
    if trimmed.starts_with('#') {
        return false;
    }
    let without_brace = trimmed.strip_suffix('{').unwrap_or(trimmed).trim_end();
    without_brace == "http"
}

/// `prefix` is nginx's `-p`, and is `None` on Unix — see `Operation::RunNginxTest` in the
/// main crate for why Windows cannot leave it out.
fn run_nginx_test(binary_path: &str, prefix: Option<&str>) -> OpResult {
    let mut command = Command::new(binary_path);
    if let Some(prefix) = prefix {
        command.args(["-p", prefix]);
    }
    match command.arg("-t").output() {
        Ok(out) => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            OpResult {
                success: out.status.success(),
                message: combined.trim().to_string(),
            }
        }
        Err(e) => OpResult {
            success: false,
            message: format!("failed to run `{binary_path} -t`: {e}"),
        },
    }
}

/// `^[A-Za-z0-9@._:-]{1,128}$` without a regex crate, plus no leading `-`: a
/// unit can never be read as a `systemctl` option, and `-.mount` (the root
/// filesystem) is out of reach.
/// A version reaches the package manager's argv, so it is held to what real
/// release numbers look like — digits separated by single dots, `4.96.3` — and
/// may only pin a package the same operation actually installs.
fn is_valid_version(version: &str) -> bool {
    version.len() <= 32
        && version.split('.').count() <= 4
        && version.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn pinned_problem(packages: &[String], pinned: &std::collections::BTreeMap<String, String>) -> Option<String> {
    pinned.iter().find_map(|(package, version)| {
        if !packages.contains(package) {
            Some(format!("{package} is pinned but not being installed"))
        } else if !is_valid_version(version) {
            Some(format!("{version:?} is not a valid version for {package}"))
        } else {
            None
        }
    })
}

fn is_valid_unit_name(unit: &str) -> bool {
    !unit.is_empty()
        && unit.len() <= 128
        && !unit.starts_with('-')
        && unit.chars().all(|c| c.is_ascii_alphanumeric() || "@._:-".contains(c))
}

fn service_control(action: &str, unit: &str) -> OpResult {
    if action != "start" && action != "stop" {
        return OpResult {
            success: false,
            message: format!("unsupported service action: {action}"),
        };
    }
    if !is_valid_unit_name(unit) {
        return OpResult {
            success: false,
            message: format!("{unit:?} is not a valid unit name — refusing"),
        };
    }
    // Windows: the Service Control Manager. macOS: launchd, `unit` being a label.
    #[cfg(any(windows, target_os = "macos"))]
    {
        platform::service_control(action, unit)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        match Command::new("systemctl").args([action, "--", unit]).output() {
            Ok(out) if out.status.success() => OpResult {
                success: true,
                message: format!("{} {unit}", if action == "start" { "started" } else { "stopped" }),
            },
            Ok(out) => OpResult {
                success: false,
                message: format!(
                    "systemctl {action} {unit} failed: {}{}",
                    String::from_utf8_lossy(&out.stdout).trim(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            },
            Err(e) => OpResult {
                success: false,
                message: format!("failed to run systemctl: {e}"),
            },
        }
    }
}

// Windows has its own (see `platform::windows_memory`), and so does macOS
// (`purge`, and no swap to reclaim by hand).
#[cfg(any(windows, target_os = "macos"))]
use platform::{drop_caches, reclaim_swap};

/// `drop_caches` only frees clean pages, so `sync` first writes the dirty ones
/// out. A failed sync is reported but doesn't stop the drop.
#[cfg(not(any(windows, target_os = "macos")))]
fn drop_caches() -> OpResult {
    let synced = matches!(Command::new("sync").status(), Ok(s) if s.success());
    match fs::write("/proc/sys/vm/drop_caches", "3") {
        Ok(()) => OpResult {
            success: true,
            message: if synced {
                "dropped page cache, dentries and inodes".to_string()
            } else {
                "dropped caches (sync failed, so dirty pages stayed)".to_string()
            },
        },
        Err(e) => OpResult {
            success: false,
            message: format!("failed to write /proc/sys/vm/drop_caches: {e}"),
        },
    }
}

/// The `/proc/meminfo` figures the swap guard needs, in kB:
/// (swap in use, MemAvailable).
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn swap_figures(meminfo: &str) -> (u64, u64) {
    let field = |name: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (field("SwapTotal").saturating_sub(field("SwapFree")), field("MemAvailable"))
}

#[derive(Debug, PartialEq)]
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
enum SwapPlan {
    /// Nothing in swap.
    Nothing,
    /// Safe to run swapoff/swapon.
    Reclaim,
    /// Too much in swap for the free RAM; the message says so.
    Refuse(String),
}

/// `swapoff` has to fit everything in swap into RAM, and the kernel will OOM-kill
/// to make room rather than give up — so refuse when what's in swap is more
/// than 80 % of MemAvailable.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn plan_swap_reclaim(swap_used_kb: u64, mem_available_kb: u64) -> SwapPlan {
    if swap_used_kb == 0 {
        SwapPlan::Nothing
    } else if swap_used_kb.saturating_mul(100) > mem_available_kb.saturating_mul(80) {
        SwapPlan::Refuse(format!(
            "{} MB is in swap but only {} MB of RAM is free — close some apps first; reclaiming now could run out of memory",
            swap_used_kb / 1024,
            mem_available_kb / 1024
        ))
    } else {
        SwapPlan::Reclaim
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reclaim_swap() -> OpResult {
    let meminfo = match fs::read_to_string("/proc/meminfo") {
        Ok(s) => s,
        Err(e) => {
            return OpResult {
                success: false,
                message: format!("could not read /proc/meminfo: {e}"),
            }
        }
    };
    let (swap_used_kb, mem_available_kb) = swap_figures(&meminfo);
    match plan_swap_reclaim(swap_used_kb, mem_available_kb) {
        SwapPlan::Nothing => OpResult {
            success: true,
            message: "no swap in use".to_string(),
        },
        SwapPlan::Refuse(message) => OpResult {
            success: false,
            message,
        },
        SwapPlan::Reclaim => {
            let off = Command::new("swapoff").arg("-a").output();
            // Always turn swap back on, even after a failed swapoff — a partial
            // one may have disabled some devices already.
            let on = Command::new("swapon").arg("-a").output();
            let failure = |name: &str, r: &io::Result<std::process::Output>| match r {
                Ok(o) if o.status.success() => None,
                Ok(o) => Some(format!("{name} -a failed: {}", String::from_utf8_lossy(&o.stderr).trim())),
                Err(e) => Some(format!("failed to run {name}: {e}")),
            };
            match (failure("swapoff", &off), failure("swapon", &on)) {
                (None, None) => OpResult {
                    success: true,
                    message: format!("moved {} MB from swap back into RAM", swap_used_kb / 1024),
                },
                (a, b) => OpResult {
                    success: false,
                    message: [a, b].into_iter().flatten().collect::<Vec<_>>().join("; "),
                },
            }
        }
    }
}

/// Smallest size `journalctl --vacuum-size` may be asked for: a typo or a bad
/// caller can't wipe the journal down to nothing.
const MIN_JOURNAL_BYTES: u64 = 50 * 1024 * 1024;

/// `^[a-z0-9-]+$`, at most 40 characters, no leading `-` so it can never be
/// read as a `snap` option.
fn is_valid_snap_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Digits only, no leading zero, at most 9 of them.
fn is_valid_snap_revision(rev: &str) -> bool {
    !rev.is_empty()
        && rev.len() <= 9
        && !rev.starts_with('0')
        && rev.chars().all(|c| c.is_ascii_digit())
}

/// Whether `snap list --all` output marks `name` at `revision` as disabled
/// (the Notes column, the last one, holds a comma-separated list).
fn snap_revision_is_disabled(listing: &str, name: &str, revision: &str) -> bool {
    listing.lines().skip(1).any(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        cols.len() >= 6
            && cols[0] == name
            && cols[2] == revision
            && cols.last().is_some_and(|notes| notes.split(',').any(|n| n == "disabled"))
    })
}

fn failed(message: String) -> OpResult {
    OpResult { success: false, message }
}

/// The updater's public key, exactly as `tauri signer generate` writes it:
/// base64 of a minisign public key file. Compiled in, never read from the
/// manifest — a caller who could pass the key could sign anything.
const UPDATE_PUBLIC_KEY: &str = include_str!("../../updater.pub");
const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;

/// `public_key` and `signature` are both in the base64 form `tauri signer`
/// produces. Only prehashed (BLAKE2b) signatures are accepted, which is all
/// `tauri signer sign` makes. Returns the signature's trusted comment, which
/// the signature covers too.
fn verify_update(public_key: &str, bytes: &[u8], signature: &str) -> Result<String, String> {
    use base64::Engine;
    let decode = |b64: &str, what: &str| -> Result<String, String> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("{what} is not valid base64: {e}"))?;
        String::from_utf8(raw).map_err(|_| format!("{what} is not text"))
    };
    let key = minisign_verify::PublicKey::decode(&decode(public_key, "the update key")?)
        .map_err(|e| format!("the update key is malformed: {e}"))?;
    let sig = minisign_verify::Signature::decode(&decode(signature, "the signature")?)
        .map_err(|e| format!("the signature is malformed: {e}"))?;
    key.verify(bytes, &sig, false)
        .map_err(|e| format!("the package's signature does not match DevsPro's update key: {e}"))?;
    Ok(sig.trusted_comment().to_string())
}

type Version = (u64, u64, u64);

/// The leading `x.y.z` of `s`; a pre-release suffix is ignored.
fn leading_version(s: &str) -> Option<Version> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let mut parts = digits.split('.').filter(|p| !p.is_empty()).map(|p| p.parse::<u64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// The version DevsPro's release files carry in their names, read from the
/// `file:` that `tauri signer sign` puts in the signed trusted comment:
/// `DevsPro_0.2.0_amd64.deb`, `DevsPro-0.2.0-1.x86_64.rpm`,
/// `DevsPro_0.2.0_x64-setup.exe`.
fn signed_version(trusted_comment: &str) -> Option<Version> {
    let file = trusted_comment.split('\t').find_map(|field| field.strip_prefix("file:"))?;
    let rest = file.strip_prefix("DevsPro")?;
    leading_version(rest.strip_prefix('_').or_else(|| rest.strip_prefix('-'))?)
}

/// The version of the release this helper shipped in — the installed one. The
/// helper crate keeps its own version number, so it's read from the app's
/// config at build time.
fn installed_version() -> Option<Version> {
    let conf: serde_json::Value = serde_json::from_str(include_str!("../../tauri.conf.json")).ok()?;
    leading_version(conf.get("version")?.as_str()?)
}

/// An update must be signed for a version newer than the one installed, so an
/// old release — validly signed, but perhaps with a since-fixed flaw — can't
/// be installed over a newer one. Bound to the signature rather than read from
/// the package, so it holds for the Windows installer as well as the .deb and
/// .rpm (whose package managers refuse downgrades on their own too).
fn check_newer(trusted_comment: &str, installed: Option<Version>) -> Result<(), String> {
    let signed = signed_version(trusted_comment)
        .ok_or_else(|| format!("the signature doesn't name a DevsPro release ({trusted_comment:?}) — refusing"))?;
    let installed = installed.ok_or("the installed version is unknown — refusing")?;
    if signed <= installed {
        let v = |(a, b, c): Version| format!("{a}.{b}.{c}");
        return Err(format!("{} is not newer than the installed {} — refusing", v(signed), v(installed)));
    }
    Ok(())
}

/// Checks everything that can be checked without reading the file. Returns
/// the package kind, taken from the extension: a .deb or .rpm on Linux, the
/// NSIS installer (.exe) on Windows. `platform::install_update` refuses a kind
/// that isn't its own.
fn check_update_path(package_path: &str) -> Result<&'static str, String> {
    let path = Path::new(package_path);
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("{package_path} is not an absolute path without .. — refusing"));
    }
    // macOS's update is Tauri's updater artifact, `DevsPro.app.tar.gz`: a bundle in a
    // tarball, which `extension()` alone would only see as "gz".
    if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".app.tar.gz")) {
        return Ok("app");
    }
    match path.extension().and_then(|e| e.to_str()) {
        Some("deb") => Ok("deb"),
        Some("rpm") => Ok("rpm"),
        Some("exe") => Ok("exe"),
        _ => Err(format!("{package_path} is not a .deb, .rpm, .exe or .app.tar.gz — refusing")),
    }
}

/// Installs a DevsPro update only if it carries a valid signature from the key
/// compiled into this binary, so this is not a way to install an arbitrary
/// package or run an arbitrary program. The file is read once and those bytes
/// are what get verified and handed on: the original sits in a user-writable
/// folder, so `platform::install_update` stages its own copy where only
/// root / Administrators can write.
fn install_update(package_path: &str, signature: &str) -> OpResult {
    let kind = match check_update_path(package_path) {
        Ok(kind) => kind,
        Err(message) => return failed(message),
    };
    match fs::symlink_metadata(package_path) {
        Ok(meta) if !meta.is_file() => return failed(format!("{package_path} is not a regular file — refusing")),
        Ok(meta) if meta.len() > MAX_UPDATE_BYTES => {
            return failed(format!("{package_path} is larger than any DevsPro package — refusing"))
        }
        Ok(_) => {}
        Err(e) => return failed(format!("could not read {package_path}: {e}")),
    }
    let bytes = match fs::read(package_path) {
        Ok(bytes) => bytes,
        Err(e) => return failed(format!("could not read {package_path}: {e}")),
    };
    let trusted_comment = match verify_update(UPDATE_PUBLIC_KEY, &bytes, signature) {
        Ok(comment) => comment,
        Err(message) => return failed(format!("{message} — refusing to install")),
    };
    if let Err(message) = check_newer(&trusted_comment, installed_version()) {
        return failed(message);
    }
    platform::install_update(kind, &bytes)
}

fn run_fixed(program: &str, args: &[&str], done: String) -> OpResult {
    match Command::new(program).args(args).output() {
        Ok(out) if out.status.success() => OpResult { success: true, message: done },
        Ok(out) => failed(format!(
            "{program} {} failed: {}{}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => failed(format!("failed to run {program}: {e}")),
    }
}

fn apt_clean() -> OpResult {
    run_fixed("apt-get", &["clean"], "cleaned the apt package cache".to_string())
}

fn vacuum_journal(max_bytes: u64) -> OpResult {
    if max_bytes < MIN_JOURNAL_BYTES {
        return failed(format!(
            "{max_bytes} bytes is below the {} MiB minimum for a journal vacuum — refusing",
            MIN_JOURNAL_BYTES / (1024 * 1024)
        ));
    }
    let arg = format!("--vacuum-size={max_bytes}");
    run_fixed(
        "journalctl",
        &[&arg],
        format!("vacuumed the journal down to {} MiB", max_bytes / (1024 * 1024)),
    )
}

fn remove_snap_revision(name: &str, revision: &str) -> OpResult {
    if !is_valid_snap_name(name) {
        return failed(format!("{name:?} is not a valid snap name — refusing"));
    }
    if !is_valid_snap_revision(revision) {
        return failed(format!("{revision:?} is not a valid snap revision — refusing"));
    }
    let listing = match Command::new("snap").args(["list", "--all"]).output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        Ok(out) => return failed(format!("snap list failed: {}", String::from_utf8_lossy(&out.stderr).trim())),
        Err(e) => return failed(format!("failed to run snap: {e}")),
    };
    if !snap_revision_is_disabled(&listing, name, revision) {
        return failed(format!("{name} revision {revision} is not a disabled revision — refusing"));
    }
    let rev_arg = format!("--revision={revision}");
    run_fixed(
        "snap",
        &["remove", name, &rev_arg],
        format!("removed {name} revision {revision}"),
    )
}

/// macOS's resolver caches answers, "no such host" included, so a hosts-file change
/// is followed by a cache flush there. Elsewhere — and for any other file — this
/// passes the result through untouched.
fn after_hosts_change(path: &Path, result: OpResult) -> OpResult {
    #[cfg(target_os = "macos")]
    if result.success && names_hosts_file(path) {
        platform::after_hosts_write();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = path;
    result
}

fn apply(allowed_prefix: &str, op: Operation) -> OpResult {
    match op {
        Operation::Ping => OpResult {
            success: true,
            message: "pong from ldm-helper".to_string(),
        },
        Operation::WriteFile { path, contents } => write_file_checked(allowed_prefix, &path, &contents),
        Operation::RemoveFile { path } => remove_file_checked(allowed_prefix, &path),
        Operation::WriteHostsFile { contents } => after_hosts_change(&hosts_path(), write_hosts_file(&contents)),
        Operation::SyncMarkedBlock {
            file_path,
            marker_begin,
            marker_end,
            block_lines,
        } => after_hosts_change(
            Path::new(&file_path),
            sync_marked_block(&file_path, &marker_begin, &marker_end, &block_lines),
        ),
        Operation::RemoveMarkedBlock {
            file_path,
            marker_begin,
            marker_end,
        } => after_hosts_change(
            Path::new(&file_path),
            remove_marked_block(&file_path, &marker_begin, &marker_end),
        ),
        Operation::EnsureNginxConfDInclude { conf_d_dir, sites_glob } => {
            ensure_nginx_confd_include(&conf_d_dir, &sites_glob)
        }
        Operation::EnsureIncludeInHttpBlock {
            config_path,
            marker_begin,
            marker_end,
            include_line,
        } => ensure_include_in_http_block(&config_path, &marker_begin, &marker_end, &include_line),
        Operation::RunNginxTest { binary_path, prefix } => {
            run_nginx_test(&binary_path, prefix.as_deref())
        }
        Operation::ReloadNginx { binary_path, prefix } => {
            platform::reload_nginx(&binary_path, prefix.as_deref())
        }
        Operation::EnsureApacheConfDInclude { conf_d_dir, include_path } => {
            ensure_apache_confd_include(&conf_d_dir, &include_path)
        }
        Operation::RunApacheTest { binary_path, server_root } => {
            run_apache_test(&binary_path, server_root.as_deref())
        }
        Operation::ReloadApache { binary_path, pid_file } => {
            platform::reload_apache(&binary_path, pid_file.as_deref())
        }
        // The prefix check stays here, not in `platform`: it is the security boundary this
        // binary exists to enforce, and it is the same on every OS. Only what "install into
        // the trust store" means is platform-specific.
        Operation::InstallRootCa { cert_path, nss_db_paths } => {
            if !is_within_prefix(allowed_prefix, &cert_path) {
                OpResult {
                    success: false,
                    message: format!("{cert_path} is outside the allowed prefix — refusing to install"),
                }
            } else {
                platform::install_root_ca(&cert_path, &nss_db_paths)
            }
        }
        Operation::InstallPackage { manager, packages, pinned } => {
            if packages.is_empty() {
                OpResult {
                    success: false,
                    message: "no packages specified".to_string(),
                }
            } else if let Some(problem) = pinned_problem(&packages, &pinned) {
                OpResult {
                    success: false,
                    message: format!("{problem} — refusing to install"),
                }
            } else {
                platform::install_package(&manager, &packages, &pinned)
            }
        }
        Operation::FixLaravelPermissions { project_path } => {
            platform::fix_laravel_permissions(&project_path)
        }
        Operation::ServiceControl { action, unit } => service_control(&action, &unit),
        Operation::DropCaches => drop_caches(),
        Operation::ReclaimSwap => reclaim_swap(),
        Operation::AptClean => apt_clean(),
        Operation::VacuumJournal { max_bytes } => vacuum_journal(max_bytes),
        Operation::RemoveSnapRevision { name, revision } => remove_snap_revision(&name, &revision),
        // No arguments: every path these touch is fixed inside `platform`.
        Operation::ClearWindowsTemp => platform::clear_windows_temp(),
        Operation::ClearWindowsUpdateCache => platform::clear_windows_update_cache(),
        Operation::ClearDeliveryOptimizationCache => platform::clear_delivery_optimization_cache(),
        Operation::RemoveSystemCrashDumps => platform::remove_system_crash_dumps(),
        Operation::InstallUpdate { package_path, signature } => install_update(&package_path, &signature),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(manifest_path) = args.get(1) else {
        eprintln!("usage: ldm-helper <manifest-path>");
        std::process::exit(2);
    };

    let manifest_path = PathBuf::from(manifest_path);
    let result_path = manifest_path.with_extension("result.json");

    let results: Vec<OpResult> = match fs::read_to_string(&manifest_path) {
        Ok(raw) => match serde_json::from_str::<Manifest>(&raw) {
            Ok(manifest) => {
                // Abort-on-first-failure within one manifest: a later op (e.g.
                // ReloadNginx) never runs if an earlier one (e.g. RunNginxTest)
                // failed, so a broken config can't get reloaded. Already-applied
                // steps are not automatically rolled back in this version.
                let prefix = manifest.allowed_write_prefix.clone();
                let mut results = Vec::new();
                let mut aborted = false;
                for op in manifest.operations {
                    if aborted {
                        results.push(OpResult {
                            success: false,
                            message: "skipped: an earlier operation in this manifest failed".to_string(),
                        });
                        continue;
                    }
                    let r = apply(&prefix, op);
                    if !r.success {
                        aborted = true;
                    }
                    results.push(r);
                }
                results
            }
            Err(e) => vec![OpResult {
                success: false,
                message: format!("invalid manifest: {e}"),
            }],
        },
        Err(e) => vec![OpResult {
            success: false,
            message: format!("could not read manifest: {e}"),
        }],
    };

    let out = serde_json::to_string_pretty(&results).unwrap_or_default();
    if let Err(e) = fs::write(&result_path, out) {
        eprintln!("failed to write result file: {e}");
        std::process::exit(1);
    }
    // Exit 0 regardless of per-op outcomes — the caller reads success/failure per
    // operation from the result file. A non-zero exit here is reserved for the
    // helper itself failing to run (unreadable manifest, unwritable result file),
    // which platform::launch_helper treats as "the elevated call itself failed."
}

/// Everything covered here is the part of this binary that edits files while running as
/// root. It had no tests at all before the Windows port needed a third block-editing
/// function alongside the two that already existed — which is exactly the wrong number of
/// similar-looking functions to leave unguarded in the one component that can overwrite
/// `/etc/hosts` and the user's real nginx.conf.
#[cfg(test)]
mod tests {
    use super::*;

    /// A seeded file in a directory of its own.
    ///
    /// The directory matters: `atomic_write` names its scratch file after the process id
    /// alone, so every test in this binary would otherwise stage through the same
    /// `.devspro-tmp-<pid>` path and rename it over each other's target — tests failing
    /// with another test's contents. That is safe in the helper itself, which applies a
    /// manifest's operations strictly one at a time in a process of its own, but it is not
    /// safe for a parallel test runner.
    struct TempDirFile {
        dir: PathBuf,
        file: PathBuf,
    }

    impl TempDirFile {
        fn with(contents: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("ldm-helper-test-{}-{seq}", std::process::id()));
            fs::create_dir_all(&dir).expect("failed to create test dir");
            let file = dir.join("target.conf");
            fs::write(&file, contents).expect("failed to seed test file");
            TempDirFile { dir, file }
        }

        fn path(&self) -> &str {
            self.file.to_str().expect("temp path is not valid UTF-8")
        }

        fn read(&self) -> String {
            fs::read_to_string(&self.file).expect("failed to read test file")
        }
    }

    impl Drop for TempDirFile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    const BEGIN: &str = "# >>> devspro >>>";
    const END: &str = "# <<< devspro <<<";

    // --- the allowed-prefix guard -------------------------------------------------

    #[test]
    fn prefix_guard_admits_only_paths_under_the_declared_prefix() {
        assert!(is_within_prefix("/home/me/.local/share/DevsPro", "/home/me/.local/share/DevsPro/nginx/sites/a.conf"));
        assert!(!is_within_prefix("/home/me/.local/share/DevsPro", "/etc/passwd"));
        // A neighbouring directory that merely shares a name prefix is still outside.
        assert!(!is_within_prefix("/home/me/DevsPro", "/home/me/DevsPro-evil/x.conf"));
    }

    #[test]
    fn prefix_guard_rejects_traversal_and_an_empty_prefix() {
        // Traversal is refused on the raw string, before any canonicalisation could be
        // fooled by a symlink under the prefix.
        assert!(!is_within_prefix("/home/me/DevsPro", "/home/me/DevsPro/../../../etc/passwd"));
        // An empty prefix would otherwise match every path — `Ping` and
        // `FixLaravelPermissions` legitimately send one, so this must never be
        // interpreted as "anywhere".
        assert!(!is_within_prefix("", "/anything"));
    }

    // --- SyncMarkedBlock ---------------------------------------------------------

    #[test]
    fn sync_replaces_an_existing_block_in_place_and_leaves_the_rest_alone() {
        let file = TempDirFile::with(&format!(
            "127.0.0.1 localhost\n{BEGIN}\n127.0.0.1 old.test\n{END}\n# trailing comment\n"
        ));
        let result = sync_marked_block(
            file.path(),
            BEGIN,
            END,
            &["127.0.0.1 new.test".to_string()],
        );
        assert!(result.success, "{}", result.message);
        assert_eq!(
            file.read(),
            format!("127.0.0.1 localhost\n{BEGIN}\n127.0.0.1 new.test\n{END}\n# trailing comment\n")
        );
    }

    #[test]
    fn sync_appends_the_block_when_the_markers_are_absent() {
        let file = TempDirFile::with("127.0.0.1 localhost\n");
        let result = sync_marked_block(file.path(), BEGIN, END, &["127.0.0.1 a.test".to_string()]);
        assert!(result.success, "{}", result.message);
        assert_eq!(
            file.read(),
            format!("127.0.0.1 localhost\n\n{BEGIN}\n127.0.0.1 a.test\n{END}\n")
        );
    }

    /// An empty set of hostnames is the normal state after removing the last site, and it
    /// has to leave an empty block behind rather than deleting the markers — the next add
    /// finds and replaces them instead of appending a second copy.
    #[test]
    fn sync_with_no_lines_keeps_an_empty_marked_block() {
        let file = TempDirFile::with(&format!("127.0.0.1 localhost\n{BEGIN}\n127.0.0.1 a.test\n{END}\n"));
        let result = sync_marked_block(file.path(), BEGIN, END, &[]);
        assert!(result.success, "{}", result.message);
        assert_eq!(file.read(), format!("127.0.0.1 localhost\n{BEGIN}\n{END}\n"));
    }

    // --- Windows: writing the hosts file in place ---------------------------------
    //
    // `write_in_place` exists because a rename over a file another process holds
    // open fails with "Access is denied" even for an administrator (issue: adding a
    // site failed after accepting UAC). These run on any Windows machine without
    // elevation: the sharing and read-only rules they exercise don't depend on it.

    #[cfg(windows)]
    mod in_place {
        use super::*;
        use std::os::windows::fs::OpenOptionsExt;

        const SHARE_READ: u32 = 1;
        const SHARE_WRITE: u32 = 2;

        fn set_readonly(path: &Path, on: bool) {
            let mut perms = fs::metadata(path).unwrap().permissions();
            perms.set_readonly(on);
            fs::set_permissions(path, perms).unwrap();
        }

        /// What another program holding the hosts file looks like: open for reading,
        /// sharing read and write but not delete.
        fn hold_open(path: &Path, share: u32) -> fs::File {
            fs::OpenOptions::new().read(true).share_mode(share).open(path).unwrap()
        }

        #[test]
        fn the_old_rename_fails_while_another_program_holds_the_file() {
            // The bug itself, kept as a test so the reason for `write_in_place` stays
            // demonstrable: if this ever starts passing, Windows changed.
            let file = TempDirFile::with("127.0.0.1 localhost\r\n");
            let _held = hold_open(&file.file, SHARE_READ | SHARE_WRITE);
            let err = atomic_write(&file.file, "new").unwrap_err();
            assert_eq!(err.raw_os_error(), Some(5));
            let _ = fs::remove_file(file.dir.join(format!(".devspro-tmp-{}", std::process::id())));
        }

        #[test]
        fn writes_while_another_program_holds_the_file() {
            let file = TempDirFile::with("127.0.0.1 localhost\r\n");
            let _held = hold_open(&file.file, SHARE_READ | SHARE_WRITE);
            write_in_place(&file.file, "127.0.0.1 localhost\r\n127.0.0.1 a.test\r\n", None).unwrap();
            assert_eq!(file.read(), "127.0.0.1 localhost\r\n127.0.0.1 a.test\r\n");
        }

        #[test]
        fn shorter_contents_leave_no_tail_of_the_old_ones() {
            let file = TempDirFile::with("127.0.0.1 localhost\r\n127.0.0.1 a-long-hostname.test\r\n");
            write_in_place(&file.file, "127.0.0.1 localhost\r\n", None).unwrap();
            assert_eq!(file.read(), "127.0.0.1 localhost\r\n");
        }

        #[test]
        fn keeps_a_backup_of_the_old_contents() {
            let file = TempDirFile::with("old\r\n");
            let backup = file.dir.join("hosts.devspro.bak");
            write_in_place(&file.file, "new\r\n", Some(&backup)).unwrap();
            assert_eq!(fs::read_to_string(&backup).unwrap(), "old\r\n");
            assert_eq!(file.read(), "new\r\n");
        }

        #[test]
        fn a_read_only_file_is_refused_and_left_as_it_was() {
            let file = TempDirFile::with("old\r\n");
            set_readonly(&file.file, true);
            let err = write_in_place(&file.file, "new\r\n", None).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(5));
            set_readonly(&file.file, false);
            assert_eq!(file.read(), "old\r\n");
        }

        #[test]
        fn waits_out_a_program_that_briefly_blocks_writers() {
            let file = TempDirFile::with("old\r\n");
            let held = hold_open(&file.file, SHARE_READ);
            let release = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(250));
                drop(held);
            });
            write_in_place(&file.file, "new\r\n", None).unwrap();
            release.join().unwrap();
            assert_eq!(file.read(), "new\r\n");
        }

        #[test]
        fn gives_up_on_a_program_that_keeps_blocking_writers() {
            let file = TempDirFile::with("old\r\n");
            let _held = hold_open(&file.file, SHARE_READ);
            let err = write_in_place(&file.file, "new\r\n", None).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(32));
            drop(_held);
            assert_eq!(file.read(), "old\r\n");
        }

        #[test]
        fn recognises_the_hosts_file_whatever_the_case() {
            let hosts = hosts_path();
            let upper = PathBuf::from(hosts.to_string_lossy().to_uppercase());
            assert!(is_hosts_file(&hosts));
            assert!(is_hosts_file(&upper));
            assert!(!is_hosts_file(&hosts.with_file_name("hosts.ics")));
        }

        #[test]
        fn hosts_errors_say_what_to_do() {
            let hosts = hosts_path();
            let msg = |code| hosts_write_error(&hosts, &io::Error::from_raw_os_error(code));
            assert!(msg(5).contains("read-only"), "{}", msg(5));
            assert!(msg(32).contains("in use by another program"), "{}", msg(32));
            assert!(msg(225).contains("Windows Security"), "{}", msg(225));
            assert!(msg(2).starts_with("failed to write"), "{}", msg(2));
        }

        #[test]
        fn other_files_keep_the_plain_error() {
            let file = TempDirFile::with("x");
            let msg = write_error(&file.file, &io::Error::from_raw_os_error(5));
            assert!(msg.starts_with("failed to write"), "{msg}");
        }
    }

    // --- RemoveMarkedBlock -------------------------------------------------------

    #[test]
    fn confd_include_keeps_a_path_with_a_space_one_argument() {
        assert_eq!(
            confd_include_line("/Users/me/Library/Application Support/com.codevionix.devspro/nginx/sites/*.conf"),
            "include \"/Users/me/Library/Application Support/com.codevionix.devspro/nginx/sites/*.conf\";\n"
        );
        assert_eq!(confd_include_line("/srv/a\"b"), "include \"/srv/a\\\"b\";\n");
    }

    #[test]
    fn apache_include_keeps_a_path_with_a_space_one_argument() {
        assert_eq!(
            apache_include_line("C:/Users/MD. Talha/AppData/Roaming/com.codevionix.devspro/apache/devspro.conf"),
            "Include \"C:/Users/MD. Talha/AppData/Roaming/com.codevionix.devspro/apache/devspro.conf\"\n"
        );
        assert_eq!(apache_include_line("/srv/a\"b"), "Include \"/srv/a\\\"b\"\n");
    }

    #[test]
    fn remove_takes_the_markers_with_it() {
        let file = TempDirFile::with(&format!("before\n{BEGIN}\ninclude x;\n{END}\nafter\n"));
        let result = remove_marked_block(file.path(), BEGIN, END);
        assert!(result.success, "{}", result.message);
        assert_eq!(file.read(), "before\nafter\n");
    }

    /// Called unconditionally on every add and remove, so the no-block case is the common
    /// one and must be a successful no-op rather than an error that aborts the manifest.
    #[test]
    fn remove_is_a_successful_no_op_when_there_is_no_block() {
        let file = TempDirFile::with("http {\n}\n");
        let result = remove_marked_block(file.path(), BEGIN, END);
        assert!(result.success, "{}", result.message);
        assert_eq!(file.read(), "http {\n}\n");
    }

    // --- EnsureIncludeInHttpBlock ------------------------------------------------

    #[test]
    fn include_goes_immediately_inside_the_http_block() {
        let file = TempDirFile::with("events {\n}\n\nhttp {\n    include mime.types;\n}\n");
        let result = ensure_include_in_http_block(file.path(), BEGIN, END, "include sites/*.conf;");
        assert!(result.success, "{}", result.message);
        assert_eq!(
            file.read(),
            format!("events {{\n}}\n\nhttp {{\n{BEGIN}\ninclude sites/*.conf;\n{END}\n    include mime.types;\n}}\n")
        );
    }

    /// Re-applied on every add, enable and remove, so running it repeatedly has to be
    /// indistinguishable from running it once.
    #[test]
    fn include_is_idempotent_and_updates_in_place() {
        let file = TempDirFile::with("http {\n    include mime.types;\n}\n");
        for line in ["include first/*.conf;", "include first/*.conf;", "include second/*.conf;"] {
            let result = ensure_include_in_http_block(file.path(), BEGIN, END, line);
            assert!(result.success, "{}", result.message);
        }
        assert_eq!(
            file.read(),
            format!("http {{\n{BEGIN}\ninclude second/*.conf;\n{END}\n    include mime.types;\n}}\n")
        );
        assert_eq!(file.read().matches(BEGIN).count(), 1, "exactly one block, never stacked");
    }

    /// The failure this whole operation exists to avoid: appended at the end of the file
    /// the include lands after `http{}` closes, where nginx rejects a `server{}` block. So
    /// a config with no `http{}` must be refused, not appended to.
    #[test]
    fn include_refuses_a_config_with_no_http_block() {
        let file = TempDirFile::with("events {\n    worker_connections 1024;\n}\n");
        let result = ensure_include_in_http_block(file.path(), BEGIN, END, "include sites/*.conf;");
        assert!(!result.success);
        assert!(result.message.contains("no `http {` block"), "{}", result.message);
        assert_eq!(file.read(), "events {\n    worker_connections 1024;\n}\n", "left untouched");
    }

    #[test]
    fn http_block_opening_ignores_comments_and_lookalikes() {
        assert!(is_http_block_opening(&"http {"));
        assert!(is_http_block_opening(&"  http{"));
        // `{` on its own line is legal nginx, and the marker still belongs after `http`.
        assert!(is_http_block_opening(&"http"));
        // A commented-out block would swallow the include into the comment.
        assert!(!is_http_block_opening(&"# http {"));
        // Other blocks and directives that merely start with the same letters.
        assert!(!is_http_block_opening(&"https {"));
        assert!(!is_http_block_opening(&"http2 on;"));
        assert!(!is_http_block_opening(&"    server {"));
    }
}

#[cfg(test)]
mod ops_tests {
    use super::*;

    #[test]
    fn unit_names_are_checked_before_systemctl_runs() {
        for ok in ["nginx", "php8.3-fpm", "postgresql@16-main", "docker.service", "a:b", &"x".repeat(128)] {
            assert!(is_valid_unit_name(ok), "{ok}");
        }
        for bad in ["", "-.mount", "--now", "nginx; reboot", "a b", "$(id)", "a/b", &"x".repeat(129), "ünit"] {
            assert!(!is_valid_unit_name(bad), "{bad}");
        }
    }

    #[test]
    fn pinned_versions_must_be_plain_release_numbers_for_packages_being_installed() {
        let packages = vec!["Docker.DockerDesktop".to_string()];
        let pin = |v: &str| std::collections::BTreeMap::from([("Docker.DockerDesktop".to_string(), v.to_string())]);
        assert_eq!(pinned_problem(&packages, &pin("4.96.3")), None);
        assert_eq!(pinned_problem(&packages, &Default::default()), None);
        for bad in ["", "4..3", "4.96.3 --force", "--version", "4.96.3;calc", "latest", "1.2.3.4.5", "4.96.3-beta"] {
            assert!(pinned_problem(&packages, &pin(bad)).is_some(), "{bad:?} was accepted");
        }
        let other = std::collections::BTreeMap::from([("Git.Git".to_string(), "2.0".to_string())]);
        assert!(pinned_problem(&packages, &other).unwrap().contains("not being installed"));
    }

    #[test]
    fn a_manifest_without_pinned_still_parses() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"allowed_write_prefix":"","operations":[{"type":"InstallPackage","manager":"winget","packages":["Git.Git"]}]}"#,
        )
        .unwrap();
        assert!(matches!(&manifest.operations[0], Operation::InstallPackage { pinned, .. } if pinned.is_empty()));
    }

    #[test]
    fn service_control_refuses_other_actions_and_bad_units_without_running_anything() {
        for action in ["restart", "mask", "disable", "", "stop --now"] {
            let r = service_control(action, "nginx");
            assert!(!r.success);
            assert!(r.message.contains("unsupported"), "{}", r.message);
        }
        let r = service_control("stop", "--force");
        assert!(!r.success);
        assert!(r.message.contains("not a valid unit name"), "{}", r.message);
    }

    #[test]
    fn localhost_only_counts_on_uncommented_lines() {
        assert!(defines_localhost("127.0.0.1\tlocalhost\n"));
        assert!(defines_localhost("::1 ip6-localhost LocalHost # v6\r\n"));
        // The stock Windows hosts file mentions localhost only in comments.
        let windows = "# localhost name resolution is handled within DNS itself.\r\n#\t127.0.0.1       localhost\r\n";
        assert!(!defines_localhost(windows));
        assert!(!defines_localhost("127.0.0.1 my-localhost\n"));
    }

    #[test]
    fn swap_guard() {
        assert_eq!(plan_swap_reclaim(0, 0), SwapPlan::Nothing);
        assert_eq!(plan_swap_reclaim(0, 4_000_000), SwapPlan::Nothing);
        // Exactly 80 % of available is still allowed; a kB more is not.
        assert_eq!(plan_swap_reclaim(800_000, 1_000_000), SwapPlan::Reclaim);
        assert!(matches!(plan_swap_reclaim(800_001, 1_000_000), SwapPlan::Refuse(_)));
        // This machine as the spec saw it: 6.6 GB in swap, 5 GB available.
        match plan_swap_reclaim(6_600 * 1024, 5_000 * 1024) {
            SwapPlan::Refuse(m) => assert_eq!(
                m,
                "6600 MB is in swap but only 5000 MB of RAM is free — close some apps first; reclaiming now could run out of memory"
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert!(matches!(plan_swap_reclaim(1, 0), SwapPlan::Refuse(_)));
    }

    #[test]
    fn swap_figures_come_from_meminfo() {
        let meminfo = "MemTotal:       16066572 kB\nMemAvailable:    5620872 kB\nSwapCached:         7220 kB\nSwapTotal:      20260340 kB\nSwapFree:       12845860 kB\n";
        assert_eq!(swap_figures(meminfo), (7_414_480, 5_620_872));
        assert_eq!(swap_figures(""), (0, 0));
    }

    #[test]
    fn new_operations_deserialize_from_the_apps_manifest_shape() {
        let raw = r#"{"allowed_write_prefix":"","operations":[
            {"type":"ServiceControl","action":"stop","unit":"nginx"},
            {"type":"DropCaches"},
            {"type":"ReclaimSwap"}
        ]}"#;
        let manifest: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(manifest.operations.len(), 3);
        assert!(matches!(&manifest.operations[0], Operation::ServiceControl { action, unit } if action == "stop" && unit == "nginx"));
        assert!(matches!(manifest.operations[1], Operation::DropCaches));
        assert!(matches!(manifest.operations[2], Operation::ReclaimSwap));
    }

    #[test]
    fn snap_names_and_revisions_are_checked() {
        for ok in ["core20", "gnome-42-2204", "firefox", "a"] {
            assert!(is_valid_snap_name(ok), "{ok}");
        }
        for bad in ["", "-x", "--revision=1", "Core", "a b", "a/b", "a_b", "x;id", "../x", &"a".repeat(41)] {
            assert!(!is_valid_snap_name(bad), "{bad}");
        }
        for ok in ["1", "2182", "123456789"] {
            assert!(is_valid_snap_revision(ok), "{ok}");
        }
        for bad in ["", "x1", "12a", "-1", "1 2", "0", "012", "1234567890", "x123", "1.5"] {
            assert!(!is_valid_snap_revision(bad), "{bad}");
        }
    }

    #[test]
    fn snap_removal_is_refused_before_anything_runs() {
        let r = remove_snap_revision("Bad Name", "12");
        assert!(!r.success && r.message.contains("not a valid snap name"), "{}", r.message);
        let r = remove_snap_revision("core20", "12x");
        assert!(!r.success && r.message.contains("not a valid snap revision"), "{}", r.message);
    }

    #[test]
    fn journal_vacuum_has_a_floor() {
        for n in [0, 1, MIN_JOURNAL_BYTES - 1] {
            let r = vacuum_journal(n);
            assert!(!r.success && r.message.contains("minimum"), "{n}: {}", r.message);
        }
    }

    #[test]
    fn only_disabled_snap_revisions_pass_the_recheck() {
        let listing = "Name    Version  Rev   Tracking       Publisher   Notes\n\
core20  20240111 2182  latest/stable  canonical** base,disabled\n\
core20  20240227 2264  latest/stable  canonical** base\n\
firefox 123.0    3836  latest/stable  mozilla**   -\n";
        assert!(snap_revision_is_disabled(listing, "core20", "2182"));
        assert!(!snap_revision_is_disabled(listing, "core20", "2264"));
        assert!(!snap_revision_is_disabled(listing, "firefox", "3836"));
        assert!(!snap_revision_is_disabled(listing, "firefox", "2182"));
        assert!(!snap_revision_is_disabled("", "core20", "2182"));
    }

    #[test]
    fn system_cleanup_operations_deserialize_from_the_apps_manifest_shape() {
        let raw = r#"{"allowed_write_prefix":"","operations":[
            {"type":"AptClean"},
            {"type":"VacuumJournal","max_bytes":209715200},
            {"type":"RemoveSnapRevision","name":"core20","revision":"2182"}
        ]}"#;
        let manifest: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(manifest.operations.len(), 3);
        assert!(matches!(manifest.operations[0], Operation::AptClean));
        assert!(matches!(manifest.operations[1], Operation::VacuumJournal { max_bytes: 209_715_200 }));
        assert!(matches!(&manifest.operations[2], Operation::RemoveSnapRevision { name, revision } if name == "core20" && revision == "2182"));
    }

    #[test]
    fn windows_cleanup_operations_deserialize_and_carry_no_paths() {
        let raw = r#"{"allowed_write_prefix":"","operations":[
            {"type":"ClearWindowsTemp"},
            {"type":"ClearWindowsUpdateCache"},
            {"type":"ClearDeliveryOptimizationCache"},
            {"type":"RemoveSystemCrashDumps"}
        ]}"#;
        let manifest: Manifest = serde_json::from_str(raw).unwrap();
        assert!(matches!(manifest.operations[0], Operation::ClearWindowsTemp));
        assert!(matches!(manifest.operations[1], Operation::ClearWindowsUpdateCache));
        assert!(matches!(manifest.operations[2], Operation::ClearDeliveryOptimizationCache));
        assert!(matches!(manifest.operations[3], Operation::RemoveSystemCrashDumps));
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    // A throwaway key made with `tauri signer generate`, and its signature of
    // TEST_PACKAGE made with `tauri signer sign` — the release key isn't
    // needed to test the check.
    const TEST_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDY3QjIwQjg0QTA1NjBCQzEKUldUQkMxYWdoQXV5WjRlWGpUelg3aTlyYllRRTRTb21SNkx2QldvSC91dkM1WUhtUlVVS3FQNXoK";
    const TEST_PACKAGE: &[u8] = b"devspro update fixture";
    const TEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUQkMxYWdoQXV5Wis4YVlPWEk1MXQyZ3RacFZtQXh0M2RoeEVzL1QzZjZBUDFjU01JQkJPbnBYVm9EYXlSakNvMXVFdmcxK0c0V3kzdWFvWDlQNjlRTkd3V0dHY1NDcXdrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzkzMjM4ODQzCWZpbGU6Zml4dHVyZS5kZWIKSmhyaW9mODd6WXVqaFZIeURxVmd6YnkzWHFqZkduWFlGSWxIV2g5WW85ZTBZeWdvZ1FFeGUxbEkzQVhrM1hqVnJZUFAvN2s5T2FQQzNhOWw5WFNBQ3c9PQo=";

    #[test]
    fn only_packages_signed_by_the_update_key_verify() {
        assert_eq!(verify_update(TEST_KEY, TEST_PACKAGE, TEST_SIGNATURE), Ok("timestamp:1793238843\tfile:fixture.deb".to_string()));
        let tampered = verify_update(TEST_KEY, b"devspro update fixturE", TEST_SIGNATURE).unwrap_err();
        assert!(tampered.contains("does not match"), "{tampered}");
        // The real key didn't make TEST_SIGNATURE.
        let other_key = verify_update(UPDATE_PUBLIC_KEY, TEST_PACKAGE, TEST_SIGNATURE).unwrap_err();
        assert!(other_key.contains("does not match"), "{other_key}");
        let garbage = verify_update(TEST_KEY, TEST_PACKAGE, "not a signature").unwrap_err();
        assert!(garbage.contains("not valid base64"), "{garbage}");
    }

    #[test]
    fn update_paths_are_checked_before_anything_is_read() {
        let abs = |p: &str| std::env::temp_dir().join(p).to_string_lossy().into_owned();
        assert_eq!(check_update_path(&abs("DevsPro_0.2.0_amd64.deb")), Ok("deb"));
        assert_eq!(check_update_path(&abs("DevsPro-0.2.0-1.x86_64.rpm")), Ok("rpm"));
        assert_eq!(check_update_path(&abs("DevsPro_0.2.0_x64-setup.exe")), Ok("exe"));
        assert_eq!(check_update_path(&abs("DevsPro_0.2.0_universal.app.tar.gz")), Ok("app"));
        let parent = std::env::temp_dir().join("..").join("x.deb").to_string_lossy().into_owned();
        for bad in ["relative/DevsPro.deb".to_string(), parent, abs("DevsPro.tar.gz"), abs("deb"), String::new()] {
            let r = install_update(&bad, TEST_SIGNATURE);
            assert!(!r.success);
            assert!(r.message.contains("refusing"), "{bad}: {}", r.message);
        }
    }

    #[test]
    fn a_package_with_a_bad_signature_is_refused_before_staging() {
        let path = std::env::temp_dir().join(format!("devspro-update-test-{}.deb", std::process::id()));
        fs::write(&path, b"not what was signed").unwrap();
        let r = install_update(&path.to_string_lossy(), TEST_SIGNATURE);
        fs::remove_file(&path).unwrap();
        assert!(!r.success);
        assert!(r.message.contains("refusing to install"), "{}", r.message);
    }

    // TEST_PACKAGE again, signed under release-style names: the name is in the
    // signed trusted comment, so it can't be changed without the key.
    const SIGNED_AS_9_9_9: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUQkMxYWdoQXV5WjJZYlRUeFQzWHNYOS8rOGRPcW91eklhMkg5WXNPM1pCc2NXQi96VUNwaEZPMmZibnlzTnU4aVlSV1NVdUtJaW1xek9hR2c2d0RVQ2hMRGh3V1JZemcwPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzkzMjQxNDEwCWZpbGU6RGV2c1Byb185LjkuOV9hbWQ2NC5kZWIKUnkrMXJEVUNTc0hYamZ1OEdXMG9ISEdKYk5jdGpQWk9tdEpCNzhlcGdPUmRidmpkUmQramJodGtTR1AxekVxaEZ0VlVCL0lFdi8rTWZwZGY2clMvQnc9PQo=";
    const SIGNED_AS_0_0_1: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUQkMxYWdoQXV5Wi9uUFRpKzM3SzRWMXNNT2FlVERBTDhGaFJycG5idm1BYm5ReVVnT25nMTh2U2dOM2tvRm9DQ1lDQ1U3R1JlWUJaZENyZjkxVWdqQTFvbHFLam9MZHc0PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzkzMjQxNDExCWZpbGU6RGV2c1Byb18wLjAuMV9hbWQ2NC5kZWIKbW1oM3hQNUVhRC9MQ3ZpclZlV1dwV1A2ZEozdjk2UUwxMEF6SS8vZ3A0N0h2VDM5YlA4ZlowOFcyNVh3N05yeGorbmVpS3Vjcm5GVVVIWEdMVnBpQVE9PQo=";

    #[test]
    fn only_a_release_signed_as_newer_than_the_installed_one_passes() {
        let installed = Some((0, 2, 0));
        let newer = verify_update(TEST_KEY, TEST_PACKAGE, SIGNED_AS_9_9_9).unwrap();
        assert_eq!(check_newer(&newer, installed), Ok(()));
        let older = verify_update(TEST_KEY, TEST_PACKAGE, SIGNED_AS_0_0_1).unwrap();
        assert_eq!(check_newer(&older, installed), Err("0.0.1 is not newer than the installed 0.2.0 — refusing".to_string()));
        assert!(check_newer(&newer, Some((9, 9, 9))).is_err(), "the same version is not an update");
        // Signed, but not under a release file name.
        let unnamed = verify_update(TEST_KEY, TEST_PACKAGE, TEST_SIGNATURE).unwrap();
        assert!(check_newer(&unnamed, installed).unwrap_err().contains("doesn't name a DevsPro release"));
        assert!(check_newer(&newer, None).is_err());
    }

    #[test]
    fn release_file_names_carry_their_version() {
        for (comment, version) in [
            ("timestamp:1\tfile:DevsPro_0.2.0_amd64.deb", (0, 2, 0)),
            ("timestamp:1\tfile:DevsPro-0.10.3-1.x86_64.rpm", (0, 10, 3)),
            ("timestamp:1\tfile:DevsPro_1.0.0_x64-setup.exe", (1, 0, 0)),
            ("timestamp:1\tfile:DevsPro_0.3.0-beta.1_amd64.deb", (0, 3, 0)),
        ] {
            assert_eq!(signed_version(comment), Some(version), "{comment}");
        }
        for odd in ["timestamp:1", "timestamp:1\tfile:Other_9.0.0_amd64.deb", "timestamp:1\tfile:DevsPro_x.deb", "file:DevsPro_1.2_amd64.deb"] {
            assert_eq!(signed_version(odd), None, "{odd}");
        }
        assert!(installed_version().is_some(), "tauri.conf.json's version must parse");
    }

    #[test]
    fn install_update_deserializes_from_the_apps_manifest_shape() {
        let raw = r#"{"allowed_write_prefix":"","operations":[
            {"type":"InstallUpdate","package_path":"/tmp/DevsPro_0.2.0_amd64.deb","signature":"c2ln"}
        ]}"#;
        let manifest: Manifest = serde_json::from_str(raw).unwrap();
        assert!(matches!(&manifest.operations[0], Operation::InstallUpdate { package_path, signature } if package_path == "/tmp/DevsPro_0.2.0_amd64.deb" && signature == "c2ln"));
    }
}
