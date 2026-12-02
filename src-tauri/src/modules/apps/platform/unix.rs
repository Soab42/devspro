//! Linux/Debian-oriented, as this catalog has been from the start. Every package name,
//! version probe and install mechanism below is the one the module used before the
//! platform split — moved, not rewritten.
//!
//! macOS compiles this too, for the nvm half it shares (`install_nvm`,
//! `installed_node_versions`, `home_dir`); everything apt is Linux's alone there.

#![cfg_attr(target_os = "macos", allow(dead_code))]

use std::path::PathBuf;
use std::process::Command;

use super::super::InstallMethod;
use super::InstallPlan;

pub fn package_manager_label() -> &'static str {
    "apt"
}

pub fn install_plan(id: &str) -> Option<InstallPlan> {
    use InstallMethod::{Binary, Git, NpmGlobal, PackageManager};
    Some(match id {
        "nginx" => InstallPlan::packages(PackageManager, &["nginx"]),
        "docker" => InstallPlan::packages(PackageManager, &["docker.io", "docker-compose"]),
        "node" => InstallPlan::packages(PackageManager, &["nodejs", "npm"]),
        "nvm" => InstallPlan::packages(Git, &[]).describe(
            "Node Version Manager — installs into ~/.nvm, deliberately no sudo. Pick a version to also install that Node release right away.",
        ),
        "mysql" => InstallPlan::packages(PackageManager, &["mysql-server"]).describe(
            "MySQL server (this machine's apt only has one installable version — no vendor repo configured for others).",
        ),
        "postgres" => InstallPlan::packages(PackageManager, &["postgresql", "postgresql-contrib"]),
        "php" => InstallPlan::packages(
            PackageManager,
            &[
                "php",
                "php-fpm",
                "php-cli",
                "php-mysql",
                "php-pgsql",
                "php-xml",
                "php-curl",
                "php-mbstring",
                "php-zip",
            ],
        )
        .describe("PHP + FPM + common extensions."),
        "python" => InstallPlan::packages(PackageManager, &["python3", "python3-pip", "python3-venv"]),
        "git" => InstallPlan::packages(PackageManager, &["git"]),
        "build-essential" => InstallPlan::packages(PackageManager, &["build-essential"]).describe(
            "gcc/make and friends — needed to build native modules for some npm/pip packages.",
        ),
        "claude-code" => InstallPlan::packages(NpmGlobal, &[]),
        "codex" => InstallPlan::packages(NpmGlobal, &[]),
        // Deliberately not apt: cloudflared is in no distro repo, and the vendor's own
        // repo would mean permanently adding a GPG key and an apt source. It ships as one
        // static binary, so the unprivileged path is both simpler and far less invasive.
        "cloudflared" => InstallPlan {
            method: Binary,
            packages: Vec::new(),
            binary_url: Some(
                "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-{arch}",
            ),
            description: None,
        },
        _ => return None,
    })
}

pub fn home_dir() -> Result<PathBuf, String> {
    std::env::var("HOME")
        .map(PathBuf::from)
        .map_err(|_| "could not determine home directory".to_string())
}

/// `~/.local/bin` — already on PATH on every mainstream desktop distro, and the
/// conventional home for user-installed binaries.
pub fn user_bin_dir() -> Result<PathBuf, String> {
    Ok(home_dir()?.join(".local/bin"))
}

/// Unix executables carry no extension.
pub fn executable_file_name(name: &str) -> String {
    name.to_string()
}

fn apt_candidate_available(pkg: &str) -> bool {
    Command::new("apt-cache")
        .args(["policy", pkg])
        .output()
        .map(|o| {
            if !o.status.success() {
                return false;
            }
            let text = String::from_utf8_lossy(&o.stdout);
            text.contains("Candidate:") && !text.contains("Candidate: (none)")
        })
        .unwrap_or(false)
}

/// Real per-version apt packages only exist for a few of these (PHP via the
/// ondrej PPA convention, PostgreSQL via PGDG, Python via deadsnakes or the
/// distro's own backport) — and only if the machine actually has the relevant
/// repo configured. Detected live rather than assumed, so a plain Ubuntu box
/// with none of those PPAs just shows the one default version with no dropdown.
/// MySQL/Node/Docker/etc. have no standard multi-version apt path without
/// adding a new repo, so they're left single-version.
/// None here: apt ships one Docker per distribution release, so there is no
/// list worth fetching.
pub fn live_versions_package(_id: &str) -> Option<&'static str> {
    None
}

pub fn published_versions(_package: &str) -> Result<Vec<String>, String> {
    Err("this package manager doesn't list versions".to_string())
}

pub fn installed_version(_package: &str) -> Option<String> {
    None
}

pub fn candidate_versions(id: &str) -> Vec<String> {
    match id {
        "php" => ["8.5", "8.4", "8.3", "8.2", "8.1", "8.0", "7.4"]
            .iter()
            .filter(|v| apt_candidate_available(&format!("php{v}-common")))
            .map(|v| v.to_string())
            .collect(),
        "postgres" => ["17", "16", "15", "14", "13"]
            .iter()
            .filter(|v| apt_candidate_available(&format!("postgresql-{v}")))
            .map(|v| v.to_string())
            .collect(),
        "python" => ["3.13", "3.12", "3.11", "3.10", "3.9"]
            .iter()
            .filter(|v| apt_candidate_available(&format!("python{v}")))
            .map(|v| v.to_string())
            .collect(),
        // Not apt-detected — nvm doesn't touch apt at all. These are just the
        // current Node major release lines; nvm resolves whichever's latest
        // patch within that major from its own remote index at install time,
        // so there's no staleness risk in naming them here.
        "nvm" => vec!["22".to_string(), "20".to_string(), "18".to_string()],
        _ => vec![],
    }
}

/// Substitutes a chosen version into that app's package list — same Debian PHP
/// packaging convention (`php{v}-*`) for every extension; just the one package
/// for PostgreSQL/Python, since versioned pip/venv/contrib companions aren't
/// reliably named the same way across every repo that provides them.
pub fn versioned_packages(id: &str, version: &str) -> Vec<String> {
    match id {
        "php" => {
            const EXTENSIONS: &[&str] = &["", "-fpm", "-cli", "-mysql", "-pgsql", "-xml", "-curl", "-mbstring", "-zip"];
            EXTENSIONS.iter().map(|ext| format!("php{version}{ext}")).collect()
        }
        "postgres" => vec![format!("postgresql-{version}")],
        "python" => vec![format!("python{version}")],
        _ => vec![],
    }
}

/// nvm is the only entry here that isn't found by looking for a binary on PATH: it is a
/// shell function sourced from a script, so nothing named `nvm` exists to find. Every other
/// catalogued tool installs a real executable under the name the catalog gives, so the
/// shared PATH lookup is the right answer.
pub fn is_installed_override(id: &str) -> Option<bool> {
    match id {
        "nvm" => Some(home_dir().map(|h| h.join(".nvm/nvm.sh").exists()).unwrap_or(false)),
        _ => None,
    }
}

pub fn install_nvm(node_version: Option<&str>) -> Result<String, String> {
    let home = home_dir()?;
    let nvm_dir = home.join(".nvm");
    let mut messages = Vec::new();

    // `node_version` goes into a shell line below: only a release number or "lts".
    if let Some(v) = node_version.filter(|v| !is_node_version(v)) {
        return Err(format!("{v:?} isn't a Node version"));
    }

    if nvm_dir.join("nvm.sh").exists() {
        messages.push("nvm is already installed".to_string());
    } else {
        let output = Command::new("git")
            .args(["clone", "--depth", "1", "https://github.com/nvm-sh/nvm.git", &nvm_dir.to_string_lossy()])
            .output()
            .map_err(|e| format!("failed to run git: {e}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        messages.push(format!("cloned nvm into {}", nvm_dir.display()));
    }

    // Like nvm's own installer: without these lines no new terminal has node or
    // npm, so neither has anything installed through npm.
    for added in add_nvm_to_profiles(&home) {
        messages.push(format!("added nvm to {added}"));
    }

    match node_version {
        Some(version) => {
            // "lts" is the newest long-term-support release, in nvm's own words.
            let (install, alias) = if version == "lts" { ("--lts", "'lts/*'") } else { (version, version) };
            let script = format!(
                "export NVM_DIR=\"{}\"; . \"$NVM_DIR/nvm.sh\"; nvm install {install} && nvm alias default {alias}",
                nvm_dir.display()
            );
            let output = Command::new("bash")
                .args(["-c", &script])
                .output()
                .map_err(|e| format!("failed to run nvm install: {e}"))?;
            let label = if version == "lts" { "LTS" } else { version };
            if output.status.success() {
                messages.push(format!("installed Node {label} via nvm and set it as default"));
            } else {
                let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
                messages.push(format!("nvm is set up, but installing Node {label} failed: {err}"));
            }
        }
        None => messages.push("open a new terminal to start using it".to_string()),
    }

    Ok(messages.join(" — "))
}

/// A Node release `nvm install` may be handed: digits and dots, or "lts".
fn is_node_version(v: &str) -> bool {
    v == "lts" || (!v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

/// The lines nvm's own installer appends to a shell profile.
const NVM_PROFILE_LINES: &str = r#"
export NVM_DIR="$HOME/.nvm"
[ -s "$NVM_DIR/nvm.sh" ] && \. "$NVM_DIR/nvm.sh"  # This loads nvm
[ -s "$NVM_DIR/bash_completion" ] && \. "$NVM_DIR/bash_completion"  # This loads nvm bash_completion
"#;

/// Shell profiles nvm's loader goes into, and whether each is created when missing.
/// Linux: ~/.bashrc always, ~/.zshrc when there is one.
const LINUX_PROFILES: &[(&str, bool)] = &[(".bashrc", true), (".zshrc", false)];
/// macOS: zsh is the default shell, so ~/.zshrc always; Terminal opens bash as a login
/// shell, which reads ~/.bash_profile, not ~/.bashrc — so that one, when there is one.
const MAC_PROFILES: &[(&str, bool)] = &[(".zshrc", true), (".bash_profile", false)];

/// Appends nvm's loader to this OS's shell profiles (see `LINUX_PROFILES` and
/// `MAC_PROFILES`), unless the file already loads nvm. Returns the files it changed.
fn add_nvm_to_profiles(home: &std::path::Path) -> Vec<String> {
    add_nvm_to_profiles_in(
        home,
        if cfg!(target_os = "macos") { MAC_PROFILES } else { LINUX_PROFILES },
    )
}

fn add_nvm_to_profiles_in(home: &std::path::Path, profiles: &[(&str, bool)]) -> Vec<String> {
    let mut changed = Vec::new();
    for &(name, create) in profiles {
        let path = home.join(name);
        if !path.exists() && !create {
            continue;
        }
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if profile_loads_nvm(&current) {
            continue;
        }
        let separator = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{separator}{NVM_PROFILE_LINES}").as_bytes()));
        if appended.is_ok() {
            changed.push(format!("~/{name}"));
        }
    }
    changed
}

/// Whether a profile already loads nvm, by these lines or the user's own.
fn profile_loads_nvm(profile: &str) -> bool {
    profile.lines().any(|l| !l.trim_start().starts_with('#') && l.contains("nvm.sh"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_release_number_or_lts_reaches_nvm() {
        for ok in ["lts", "22", "20.11.1"] {
            assert!(is_node_version(ok), "{ok}");
        }
        for bad in ["", "22; rm -rf ~", "lts/*", "node", "$(id)"] {
            assert!(!is_node_version(bad), "{bad}");
        }
    }

    #[test]
    fn nvm_is_added_to_bashrc_once_and_to_zshrc_only_if_it_exists() {
        let home = std::env::temp_dir().join(format!("devspro-nvm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".bashrc"), "alias ll='ls -l'").unwrap();

        assert_eq!(add_nvm_to_profiles_in(&home, LINUX_PROFILES), ["~/.bashrc"]);
        let bashrc = std::fs::read_to_string(home.join(".bashrc")).unwrap();
        assert!(bashrc.starts_with("alias ll='ls -l'\n"), "{bashrc}");
        assert!(bashrc.contains(r#"\. "$NVM_DIR/nvm.sh""#), "{bashrc}");
        assert!(!home.join(".zshrc").exists());

        // Again: already there, nothing added.
        assert!(add_nvm_to_profiles_in(&home, LINUX_PROFILES).is_empty());
        assert_eq!(std::fs::read_to_string(home.join(".bashrc")).unwrap(), bashrc);

        std::fs::write(home.join(".zshrc"), "").unwrap();
        assert_eq!(add_nvm_to_profiles_in(&home, LINUX_PROFILES), ["~/.zshrc"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// macOS's default shell is zsh, so ~/.zshrc is created when missing; ~/.bashrc is
    /// never touched (a login bash reads ~/.bash_profile instead).
    #[test]
    fn on_a_mac_nvm_goes_into_a_created_zshrc() {
        let home = std::env::temp_dir().join(format!("devspro-nvm-mac-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();

        assert_eq!(add_nvm_to_profiles_in(&home, MAC_PROFILES), ["~/.zshrc"]);
        assert!(std::fs::read_to_string(home.join(".zshrc")).unwrap().contains("nvm.sh"));
        assert!(!home.join(".bashrc").exists());
        assert!(!home.join(".bash_profile").exists());

        std::fs::write(home.join(".bash_profile"), "export A=1\n").unwrap();
        assert_eq!(add_nvm_to_profiles_in(&home, MAC_PROFILES), ["~/.bash_profile"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_commented_out_nvm_line_does_not_count() {
        assert!(!profile_loads_nvm("# . ~/.nvm/nvm.sh"));
        assert!(profile_loads_nvm("source ~/.nvm/nvm.sh"));
    }

    /// Pins every apt package name and its order.
    ///
    /// These are what actually reaches `apt-get install` on a user's machine, and a typo or
    /// a dropped extension here is invisible until an install silently comes up short — the
    /// PHP list in particular is nine packages whose absence only shows up later as a
    /// missing extension. Written out in full rather than sampled, because the point is to
    /// notice any change at all.
    #[test]
    fn apt_package_lists_are_exactly_what_they_have_always_been() {
        let packages = |id: &str| install_plan(id).map(|plan| plan.packages).unwrap_or_default();

        assert_eq!(packages("nginx"), ["nginx"]);
        assert_eq!(packages("docker"), ["docker.io", "docker-compose"]);
        assert_eq!(packages("node"), ["nodejs", "npm"]);
        assert_eq!(packages("mysql"), ["mysql-server"]);
        assert_eq!(packages("postgres"), ["postgresql", "postgresql-contrib"]);
        assert_eq!(
            packages("php"),
            [
                "php",
                "php-fpm",
                "php-cli",
                "php-mysql",
                "php-pgsql",
                "php-xml",
                "php-curl",
                "php-mbstring",
                "php-zip",
            ]
        );
        assert_eq!(packages("python"), ["python3", "python3-pip", "python3-venv"]);
        assert_eq!(packages("git"), ["git"]);
        assert_eq!(packages("build-essential"), ["build-essential"]);

        // The unprivileged methods carry no package names at all.
        assert!(packages("nvm").is_empty());
        assert!(packages("claude-code").is_empty());
        assert!(packages("codex").is_empty());
        assert!(packages("cloudflared").is_empty());
    }

    /// Which mechanism each entry uses is a deliberate decision documented at length in the
    /// module header — nvm and the npm tools stay unprivileged on purpose, and cloudflared
    /// is a download rather than a vendor apt repo. Moving one to the elevated path would
    /// be a change in kind, not a detail.
    #[test]
    fn install_mechanisms_are_the_ones_the_module_argues_for() {
        let method = |id: &str| install_plan(id).map(|plan| plan.method);

        assert_eq!(method("nvm"), Some(InstallMethod::Git));
        assert_eq!(method("claude-code"), Some(InstallMethod::NpmGlobal));
        assert_eq!(method("codex"), Some(InstallMethod::NpmGlobal));
        assert_eq!(method("cloudflared"), Some(InstallMethod::Binary));
        for id in ["nginx", "docker", "node", "mysql", "postgres", "php", "python", "git", "build-essential"] {
            assert_eq!(method(id), Some(InstallMethod::PackageManager), "{id}");
        }
    }

    #[test]
    fn every_catalogued_app_can_be_installed() {
        for id in crate::modules::apps::catalog_ids() {
            assert!(install_plan(id).is_some(), "{id} has no install plan");
        }
    }

    /// The versioned substitution follows Debian's `php{v}-*` convention exactly; getting it
    /// wrong installs the default version while telling the user it installed theirs.
    #[test]
    fn versioned_php_keeps_every_extension() {
        assert_eq!(
            versioned_packages("php", "8.3"),
            [
                "php8.3",
                "php8.3-fpm",
                "php8.3-cli",
                "php8.3-mysql",
                "php8.3-pgsql",
                "php8.3-xml",
                "php8.3-curl",
                "php8.3-mbstring",
                "php8.3-zip",
            ]
        );
        assert_eq!(versioned_packages("postgres", "16"), ["postgresql-16"]);
        assert_eq!(versioned_packages("python", "3.12"), ["python3.12"]);
    }
}

/// Node releases nvm has actually installed, newest first. Directory names carry a
/// leading `v` that callers don't want.
pub fn installed_node_versions() -> Vec<String> {
    let Ok(home) = home_dir() else {
        return Vec::new();
    };
    std::fs::read_dir(home.join(".nvm/versions/node"))
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.file_name().to_str().map(|s| s.trim_start_matches('v').to_string()))
                .collect()
        })
        .unwrap_or_default()
}
