//! macOS: an app opened from Finder, the Dock or Launchpad starts with launchd's
//! PATH, `/usr/bin:/bin:/usr/sbin:/sbin`, and nothing the user installed — not
//! Homebrew's docker, php, composer or nginx, not nvm's node. Every module finds
//! its tools through PATH (`modules::tools`), so this fixes it once, at startup,
//! before any thread exists: the user's login shell is asked for its PATH, and
//! Homebrew's and MacPorts' usual folders are added after it in case that fails.
//!
//! Linux desktops start apps from a session that already read the profile, and
//! Windows reads PATH from the registry, so this is macOS only.

#[cfg(target_os = "macos")]
pub fn fix_path() {
    use std::time::Duration;

    let current = std::env::var("PATH").unwrap_or_default();
    let from_shell = login_shell_path(Duration::from_secs(3)).unwrap_or_default();
    let merged = merge(&[&from_shell, &current, FALLBACK_DIRS]);
    if !merged.is_empty() {
        // Single-threaded here: called first thing in `run()`, before Tauri starts.
        std::env::set_var("PATH", merged);
    }
}

#[cfg(not(target_os = "macos"))]
pub fn fix_path() {}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const FALLBACK_DIRS: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/local/sbin:/opt/local/bin:/opt/local/sbin:/usr/bin:/bin:/usr/sbin:/sbin";

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const START: &str = "__DEVSPRO_PATH_START__";
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const END: &str = "__DEVSPRO_PATH_END__";

/// `$SHELL -l -i -c`: login for `.zprofile` (where `brew shellenv` goes) and
/// interactive for `.zshrc` (where nvm goes). Markers, because an interactive
/// shell may print a banner or a prompt around the output. A shell that hangs
/// on its rc files is abandoned after `timeout`.
#[cfg(target_os = "macos")]
fn login_shell_path(timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    let shell = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/zsh".into());
    let mut child = Command::new(&shell)
        .args(["-l", "-i", "-c", &format!("printf '%s%s%s' '{START}' \"$PATH\" '{END}'")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    extract(&out)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn extract(output: &str) -> Option<String> {
    let rest = &output[output.find(START)? + START.len()..];
    let path = &rest[..rest.find(END)?];
    (!path.trim().is_empty()).then(|| path.trim().to_string())
}

/// Joins PATH strings in order, keeping the first copy of each absolute folder.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn merge(parts: &[&str]) -> String {
    let mut seen = std::collections::HashSet::new();
    parts
        .iter()
        .flat_map(|p| p.split(':'))
        .filter(|d| d.starts_with('/') && seen.insert(*d))
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_is_read_between_the_markers_whatever_the_shell_prints_around_it() {
        let out = format!("Last login: today\n{START}/opt/homebrew/bin:/usr/bin{END}% ");
        assert_eq!(extract(&out).as_deref(), Some("/opt/homebrew/bin:/usr/bin"));
        assert_eq!(extract("no markers"), None);
        assert_eq!(extract(&format!("{START}{END}")), None);
    }

    #[test]
    fn merging_keeps_order_and_drops_repeats_and_relative_entries() {
        assert_eq!(
            merge(&["/opt/homebrew/bin:/usr/bin", ".:/usr/bin:/bin", "/opt/homebrew/bin:/sbin"]),
            "/opt/homebrew/bin:/usr/bin:/bin:/sbin"
        );
    }
}
