//! Homebrew, which is how nginx, PHP, Apache, NSS's `certutil` and the Apps page's tools
//! get onto a Mac. Shared by `nginx_ssl` and `apps`.
//!
//! Homebrew refuses to run as root, and the elevated helper refuses to run it for the
//! same reason, so everything here runs as the user, unelevated. That is also why a
//! Homebrew nginx or php-fpm runs as the user: since macOS 10.14 an unprivileged process
//! may bind ports below 1024, so nothing needs root to serve 80 and 443.
//!
//! Only macOS calls the process-running half; the parsing half is pure and compiled (and
//! tested) everywhere.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::{Path, PathBuf};

/// The official installer command, as brew.sh gives it. Shown, never run: installing
/// Homebrew is the user's decision and asks for their password in a terminal.
pub const INSTALL_COMMAND: &str =
    r#"/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)""#;

/// What to tell a user who has no Homebrew.
pub fn missing_message() -> String {
    format!(
        "Homebrew was not found. Install it from https://brew.sh by running {INSTALL_COMMAND} in Terminal, then try again."
    )
}

/// The `brew` executable: Apple Silicon's prefix, then Intel's, then PATH.
pub fn find() -> Option<String> {
    ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"]
        .iter()
        .find(|p| Path::new(p).is_file())
        .map(|p| p.to_string())
        .or_else(|| crate::modules::tools::find("brew"))
}

/// Homebrew's prefix, from where `brew` itself lives (`<prefix>/bin/brew`), without
/// spawning Ruby to ask.
pub fn prefix() -> Option<PathBuf> {
    let brew = find()?;
    let brew = std::fs::canonicalize(&brew).unwrap_or_else(|_| PathBuf::from(brew));
    // Intel installs keep brew itself under /usr/local/Homebrew/bin/brew, linked from
    // /usr/local/bin; the prefix is still /usr/local.
    let bin = brew.parent()?;
    let root = bin.parent()?;
    if root.file_name().is_some_and(|n| n == "Homebrew") && root.parent() == Some(Path::new("/usr/local")) {
        return Some(PathBuf::from("/usr/local"));
    }
    Some(root.to_path_buf())
}

/// Every prefix a Homebrew install may live under, the detected one first.
pub fn candidate_prefixes() -> Vec<PathBuf> {
    let mut prefixes: Vec<PathBuf> = prefix().into_iter().collect();
    for p in ["/opt/homebrew", "/usr/local"] {
        let p = PathBuf::from(p);
        if !prefixes.contains(&p) {
            prefixes.push(p);
        }
    }
    prefixes
}

/// A formula, cask or flag Homebrew may be handed: what its own names are made of. Every
/// value reaches `brew`'s argv, so nothing looser passes.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._+-/".contains(c))
}

/// The keg (formula name) a resolved path sits in — `nginx` for
/// `/opt/homebrew/Cellar/nginx/1.27.3/bin/nginx`, `php@8.3` for a versioned one.
fn keg_of(canonical_path: &str) -> Option<String> {
    let (_, rest) = canonical_path.split_once("/Cellar/")?;
    rest.split('/').next().filter(|k| !k.is_empty()).map(str::to_string)
}

/// The formula whose keg holds `binary`, if Homebrew installed it.
pub fn formula_of(binary: &str) -> Option<String> {
    let canonical = std::fs::canonicalize(binary).ok()?;
    keg_of(&canonical.to_string_lossy())
}

/// `brew` with the environment a non-interactive run from a GUI app needs: no prompts,
/// no hints, no analytics notice. Homebrew's own bin first on PATH, so the tools it calls
/// (git, curl) are the ones it expects.
pub fn command(brew: &str) -> std::process::Command {
    let mut command = crate::modules::tools::command(brew);
    command
        .env("NONINTERACTIVE", "1")
        .env("HOMEBREW_NO_ENV_HINTS", "1")
        .env("HOMEBREW_NO_ANALYTICS_MESSAGE", "1")
        .stdin(std::process::Stdio::null());
    command
}

fn output_text(out: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    format!("{}\n{}", stdout.trim(), stderr.trim()).trim().to_string()
}

/// The last `lines` lines of a long brew transcript — the part that says what happened.
fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// `brew install` of `formulae` and, separately (brew cannot mix them in one call),
/// `--cask` installs of `casks`. As the user, never elevated.
pub fn install(formulae: &[String], casks: &[String]) -> Result<String, String> {
    let brew = find().ok_or_else(missing_message)?;
    if let Some(bad) = formulae.iter().chain(casks).find(|n| !is_valid_name(n)) {
        return Err(format!("{bad:?} isn't a Homebrew package name"));
    }
    let mut messages = Vec::new();
    for (names, cask) in [(formulae, false), (casks, true)] {
        if names.is_empty() {
            continue;
        }
        let mut command = command(&brew);
        command.arg("install");
        if cask {
            command.arg("--cask");
        }
        let out = command
            .args(names)
            .output()
            .map_err(|e| format!("failed to run brew: {e}"))?;
        let text = output_text(&out);
        if !out.status.success() {
            return Err(format!("brew install {} failed: {}", names.join(" "), tail(&text, 12)));
        }
        messages.push(format!("installed {} with Homebrew", names.join(", ")));
    }
    Ok(messages.join("; "))
}

/// `brew services <action> <formula>`: a per-user LaunchAgent, so it runs as the user and
/// comes back at login, the way Homebrew documents running its services.
pub fn services(action: &str, formula: &str) -> Result<String, String> {
    if !matches!(action, "start" | "stop" | "restart") || !is_valid_name(formula) {
        return Err(format!("refusing brew services {action} {formula}"));
    }
    let brew = find().ok_or_else(missing_message)?;
    let out = command(&brew)
        .args(["services", action, formula])
        .output()
        .map_err(|e| format!("failed to run brew services: {e}"))?;
    let text = output_text(&out);
    if out.status.success() {
        Ok(if text.is_empty() {
            format!("brew services {action} {formula}")
        } else {
            tail(&text, 3)
        })
    } else {
        Err(format!("brew services {action} {formula} failed: {}", tail(&text, 6)))
    }
}

/// One formula as `brew info --json=v2` describes it — only what the version pickers use.
#[derive(Debug, Clone, PartialEq)]
pub struct FormulaInfo {
    pub name: String,
    pub aliases: Vec<String>,
    pub stable: Option<String>,
    pub disabled: bool,
}

/// Parses `brew info --json=v2 <formula>...` output.
pub fn parse_info(json: &str) -> Result<Vec<FormulaInfo>, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("unreadable brew info: {e}"))?;
    let formulae = value
        .get("formulae")
        .and_then(|f| f.as_array())
        .ok_or("brew info listed no formulae")?;
    Ok(formulae
        .iter()
        .filter_map(|f| {
            let name = f.get("name")?.as_str()?.to_string();
            let aliases = f
                .get("aliases")
                .and_then(|a| a.as_array())
                .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            let stable = f
                .get("versions")
                .and_then(|v| v.get("stable"))
                .and_then(|s| s.as_str())
                .map(str::to_string);
            let disabled = f.get("disabled").and_then(|d| d.as_bool()).unwrap_or(false);
            Some(FormulaInfo {
                name,
                aliases,
                stable,
                disabled,
            })
        })
        .collect())
}

/// Of the formula names asked about, the ones `info` shows as installable — by name or
/// by alias (`php@8.4` is an alias of `php` while 8.4 is the newest), and not disabled.
/// Order follows `wanted`.
pub fn installable<'a>(wanted: &[&'a str], info: &[FormulaInfo]) -> Vec<&'a str> {
    wanted
        .iter()
        .copied()
        .filter(|w| {
            info.iter()
                .any(|f| !f.disabled && (f.name == *w || f.aliases.iter().any(|a| a == w)))
        })
        .collect()
}

/// `brew info --json=v2` for `names`, as the user. One call for all of them, since each
/// brew start-up costs about a second; if one name is unknown brew fails the whole call,
/// so then each is asked about on its own.
pub fn info(names: &[&str]) -> Vec<FormulaInfo> {
    let Some(brew) = find() else {
        return Vec::new();
    };
    let ask = |names: &[&str]| -> Option<Vec<FormulaInfo>> {
        let out = command(&brew)
            .args(["info", "--json=v2", "--formula"])
            .args(names)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_info(&String::from_utf8_lossy(&out.stdout)).ok()
    };
    if let Some(all) = ask(names) {
        return all;
    }
    names.iter().filter_map(|n| ask(&[n])).flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = r#"{
      "formulae": [
        {"name": "php", "full_name": "php", "aliases": ["php@8.4"], "versions": {"stable": "8.4.5", "head": "HEAD", "bottle": true}, "disabled": false},
        {"name": "php@8.3", "aliases": [], "versions": {"stable": "8.3.19"}, "disabled": false},
        {"name": "php@8.0", "aliases": [], "versions": {"stable": "8.0.30"}, "disabled": true}
      ],
      "casks": []
    }"#;

    #[test]
    fn reads_name_aliases_stable_version_and_disabled() {
        let info = parse_info(INFO).unwrap();
        assert_eq!(info.len(), 3);
        assert_eq!(info[0].name, "php");
        assert_eq!(info[0].aliases, ["php@8.4"]);
        assert_eq!(info[0].stable.as_deref(), Some("8.4.5"));
        assert!(!info[0].disabled);
        assert!(info[2].disabled);
    }

    #[test]
    fn installable_matches_aliases_and_skips_disabled_and_unknown() {
        let info = parse_info(INFO).unwrap();
        assert_eq!(
            installable(&["php@8.4", "php@8.3", "php@8.2", "php@8.0"], &info),
            ["php@8.4", "php@8.3"]
        );
    }

    #[test]
    fn unreadable_info_is_an_error() {
        assert!(parse_info("not json").is_err());
        assert!(parse_info("{}").is_err());
    }

    #[test]
    fn cellar_paths_name_their_formula() {
        assert_eq!(keg_of("/opt/homebrew/Cellar/nginx/1.27.3/bin/nginx").as_deref(), Some("nginx"));
        assert_eq!(keg_of("/usr/local/Cellar/php@8.3/8.3.19/sbin/php-fpm").as_deref(), Some("php@8.3"));
        assert_eq!(keg_of("/opt/homebrew/Cellar/nginx-full/1/bin/nginx").as_deref(), Some("nginx-full"));
        assert_eq!(keg_of("/opt/local/sbin/nginx"), None);
    }

    #[test]
    fn only_plain_package_names_reach_brew() {
        for ok in ["nginx", "php@8.3", "postgresql@17", "docker", "homebrew/cask/docker", "libc++"] {
            assert!(is_valid_name(ok), "{ok}");
        }
        for bad in ["", "--force", "nginx; rm -rf ~", "a b", "$(id)"] {
            assert!(!is_valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_transcript_is_cut_to_its_last_lines() {
        assert_eq!(tail("a\n\nb\nc\nd", 2), "c\nd");
        assert_eq!(tail("x", 5), "x");
    }
}
