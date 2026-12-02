//! macOS: Homebrew, run as the user. Homebrew refuses to run as root, and the elevated
//! helper refuses to run it, so unlike apt and winget nothing here asks for a password —
//! `brew install` runs in this process, unelevated. Without Homebrew an install says so
//! and gives the official install command; it never installs Homebrew by itself.
//!
//! Package names are Homebrew's. A cask (an `.app`, here only Docker Desktop) is written
//! `cask:<name>`, because one `brew install` cannot mix casks and formulae and the batch
//! installer sorts every package into one list. Versioned formulae (`php@8.3`,
//! `postgresql@17`) are keg-only — not linked onto PATH — which is why detection looks in
//! their kegs too.
//!
//! nvm is set up exactly as on Linux (shared from `unix.rs`), except that its loader goes
//! into ~/.zshrc, zsh being the default shell.

use std::path::{Path, PathBuf};

use super::super::InstallMethod;
use super::InstallPlan;
use crate::modules::nginx_ssl::brew;

pub use super::unix::{home_dir, install_nvm, installed_node_versions};

/// The prefix marking a cask in a package list.
const CASK: &str = "cask:";

pub fn package_manager_label() -> &'static str {
    "brew"
}

pub fn install_plan(id: &str) -> Option<InstallPlan> {
    use InstallMethod::{Git, NpmGlobal, PackageManager, SystemInstaller};
    Some(match id {
        "nginx" => InstallPlan::packages(PackageManager, &["nginx"]),
        "docker" => InstallPlan::packages(PackageManager, &["cask:docker"]).describe(
            "Docker Desktop (Homebrew cask). Open it once from Applications after installing, to accept its terms and start the engine.",
        ),
        "node" => InstallPlan::packages(PackageManager, &["node"]),
        "nvm" => InstallPlan::packages(Git, &[]).describe(
            "Node Version Manager — installs into ~/.nvm, deliberately no sudo. Pick a version to also install that Node release right away.",
        ),
        "mysql" => InstallPlan::packages(PackageManager, &["mysql"])
            .describe("MySQL server. Start it with `brew services start mysql`."),
        "postgres" => InstallPlan::packages(PackageManager, &["postgresql@17"])
            .describe("PostgreSQL server. Start it with `brew services start postgresql@<version>`."),
        "php" => InstallPlan::packages(PackageManager, &["php"])
            .describe("PHP with PHP-FPM and the common extensions built in. DevsPro starts its FPM pool when a site needs it."),
        "python" => InstallPlan::packages(PackageManager, &["python"]),
        "git" => InstallPlan::packages(PackageManager, &["git"]),
        "build-essential" => InstallPlan::packages(SystemInstaller, &[]).describe(
            "Apple's Command Line Tools — clang, make, git. Installed through Apple's own installer window.",
        ),
        "claude-code" => InstallPlan::packages(NpmGlobal, &[]),
        "codex" => InstallPlan::packages(NpmGlobal, &[]),
        // Homebrew packages cloudflared itself, so no release download is needed here.
        "cloudflared" => InstallPlan::packages(PackageManager, &["cloudflared"]),
        _ => return None,
    })
}

/// Unused on macOS (no catalogued app is a bare download here), but the shared installer
/// needs somewhere: the same `~/.local/bin` as Linux.
pub fn user_bin_dir() -> Result<PathBuf, String> {
    Ok(home_dir()?.join(".local/bin"))
}

pub fn executable_file_name(name: &str) -> String {
    name.to_string()
}

pub fn live_versions_package(_id: &str) -> Option<&'static str> {
    None
}

pub fn published_versions(_package: &str) -> Result<Vec<String>, String> {
    Err("this package manager doesn't list versions".to_string())
}

pub fn installed_version(_package: &str) -> Option<String> {
    None
}

/// The versioned formulae offered per app, newest first, before asking Homebrew which
/// exist: one `brew info` per app, so an old one Homebrew has dropped simply isn't offered.
fn versioned_formulae(id: &str) -> Option<(&'static str, &'static [&'static str])> {
    Some(match id {
        "php" => ("php@", &["8.5", "8.4", "8.3", "8.2", "8.1"]),
        "postgres" => ("postgresql@", &["18", "17", "16", "15", "14"]),
        "python" => ("python@", &["3.14", "3.13", "3.12", "3.11", "3.10"]),
        _ => return None,
    })
}

pub fn candidate_versions(id: &str) -> Vec<String> {
    if id == "nvm" {
        // As on Linux: nvm resolves the latest patch of each major itself.
        return vec!["22".to_string(), "20".to_string(), "18".to_string()];
    }
    let Some((stem, versions)) = versioned_formulae(id) else {
        return Vec::new();
    };
    if brew::find().is_none() {
        return Vec::new();
    }
    let names: Vec<String> = versions.iter().map(|v| format!("{stem}{v}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let info = brew::info(&names);
    brew::installable(&names, &info)
        .into_iter()
        .filter_map(|name| name.strip_prefix(stem))
        .map(str::to_string)
        .collect()
}

pub fn versioned_packages(id: &str, version: &str) -> Vec<String> {
    match versioned_formulae(id) {
        Some((stem, _)) => vec![format!("{stem}{version}")],
        None => Vec::new(),
    }
}

/// `xcode-select -p` names an existing folder once Apple's Command Line Tools (or Xcode)
/// are installed. Before that, /usr/bin/git, /usr/bin/python3 and /usr/bin/gcc exist all
/// the same — as stubs that only offer to install them — so PATH can't be trusted for
/// those three.
fn command_line_tools_installed() -> bool {
    std::process::Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .is_some_and(|p| !p.is_empty() && Path::new(&p).is_dir())
}

/// `<prefix>/<rel>` exists under any Homebrew prefix.
fn in_brew(rel: &str) -> bool {
    brew::candidate_prefixes().iter().any(|p| p.join(rel).exists())
}

/// Any keg `<prefix>/opt/<stem>*` with `bin/<binary>` — the keg-only versioned formulae.
fn in_versioned_keg(stem: &str, binary: &str) -> bool {
    brew::candidate_prefixes().iter().any(|prefix| {
        std::fs::read_dir(prefix.join("opt"))
            .map(|entries| {
                entries.flatten().any(|e| {
                    e.file_name().to_string_lossy().starts_with(stem) && e.path().join("bin").join(binary).exists()
                })
            })
            .unwrap_or(false)
    })
}

pub fn is_installed_override(id: &str) -> Option<bool> {
    let on_path = crate::modules::tools::is_available;
    match id {
        "nvm" => Some(home_dir().map(|h| h.join(".nvm/nvm.sh").exists()).unwrap_or(false)),
        "build-essential" => Some(command_line_tools_installed()),
        "git" => Some(in_brew("bin/git") || command_line_tools_installed()),
        "python" => Some(
            in_brew("bin/python3")
                || Path::new("/Library/Frameworks/Python.framework").is_dir()
                || command_line_tools_installed(),
        ),
        "php" => Some(on_path("php") || in_versioned_keg("php@", "php")),
        "postgres" => Some(
            on_path("psql")
                || in_versioned_keg("postgresql@", "psql")
                || in_brew("opt/libpq/bin/psql")
                || Path::new("/Applications/Postgres.app").is_dir(),
        ),
        "docker" => Some(on_path("docker") || Path::new("/Applications/Docker.app").is_dir()),
        _ => None,
    }
}

/// Formulae and casks (`cask:` prefix) apart, in their original order.
fn split_casks(packages: &[String]) -> (Vec<String>, Vec<String>) {
    let mut formulae = Vec::new();
    let mut casks = Vec::new();
    for package in packages {
        match package.strip_prefix(CASK) {
            Some(cask) => casks.push(cask.to_string()),
            None => formulae.push(package.clone()),
        }
    }
    (formulae, casks)
}

/// `brew install` of the batch, as the user. (success, message), as the elevated
/// package managers report it.
pub fn install_packages(packages: &[String]) -> (bool, String) {
    let (formulae, casks) = split_casks(packages);
    match brew::install(&formulae, &casks) {
        Ok(message) => (true, message),
        Err(message) => (false, message),
    }
}

/// Opens Apple's installer for the Command Line Tools. It runs in its own window, so this
/// returns as soon as that window is up.
pub fn install_command_line_tools() -> Result<String, String> {
    if command_line_tools_installed() {
        return Ok("the Command Line Tools are already installed".to_string());
    }
    let out = std::process::Command::new("/usr/bin/xcode-select")
        .arg("--install")
        .output()
        .map_err(|e| format!("failed to run xcode-select: {e}"))?;
    if out.status.success() {
        Ok("Apple's installer is open — finish it there, then recheck".to_string())
    } else {
        let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if said.is_empty() {
            "xcode-select --install failed".to_string()
        } else {
            said
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalogued_app_can_be_installed() {
        for id in crate::modules::apps::catalog_ids() {
            assert!(install_plan(id).is_some(), "{id} has no install plan");
        }
    }

    #[test]
    fn nothing_is_installed_through_the_elevated_helper_or_apt() {
        for id in crate::modules::apps::catalog_ids() {
            let plan = install_plan(id).unwrap();
            for package in &plan.packages {
                assert!(brew::is_valid_name(package.trim_start_matches(CASK)), "{id}: {package}");
                assert!(!package.contains("docker.io") && !package.starts_with("php-"), "{id}: {package}");
            }
        }
    }

    #[test]
    fn casks_are_split_from_formulae() {
        let (formulae, casks) = split_casks(&["cask:docker".to_string(), "nginx".to_string(), "php@8.3".to_string()]);
        assert_eq!(formulae, ["nginx", "php@8.3"]);
        assert_eq!(casks, ["docker"]);
    }

    #[test]
    fn versions_map_to_versioned_formulae() {
        assert_eq!(versioned_packages("php", "8.3"), ["php@8.3"]);
        assert_eq!(versioned_packages("postgres", "16"), ["postgresql@16"]);
        assert_eq!(versioned_packages("python", "3.12"), ["python@3.12"]);
        assert!(versioned_packages("nginx", "1").is_empty());
    }
}
