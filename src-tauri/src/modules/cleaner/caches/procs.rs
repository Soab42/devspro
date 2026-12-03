//! Which running processes hold a cache open. A cache whose owner is running
//! is reported as blocked rather than cleaned underneath it.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::snapshot;

/// One running process: its short name and argument list. On Windows the
/// name is the executable's, lower-cased and without ".exe".
#[derive(Debug, Clone, Default)]
pub struct Proc {
    pub comm: String,
    pub args: Vec<String>,
}

/// macOS has no /proc: `ps` lists every process, once for the executable and
/// once for the argument list, joined by pid. The name is the executable's
/// file name (`Google Chrome`, `node`, `java`), as Linux's `comm` is. Another
/// user's process keeps its name with no arguments.
#[cfg(target_os = "macos")]
pub fn snapshot() -> Vec<Proc> {
    let ps = |format: &str| {
        std::process::Command::new("/bin/ps")
            .args(["-axww", "-o", format])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    parse_ps(&ps("pid=,comm="), &ps("pid=,args="))
}

/// One `pid rest` per line, as `ps -o pid=,X=` prints them.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn ps_rows(text: &str) -> Vec<(u32, &str)> {
    text.lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
            Some((pid.parse().ok()?, rest.trim()))
        })
        .collect()
}

/// `comms` from `ps -axww -o pid=,comm=`, `args` from `ps -axww -o pid=,args=`.
/// `ps` shows an unreadable argument list as `(name)`; that is no argument.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_ps(comms: &str, args: &str) -> Vec<Proc> {
    let args: std::collections::HashMap<u32, &str> = ps_rows(args).into_iter().collect();
    ps_rows(comms)
        .into_iter()
        .filter(|(_, comm)| !comm.is_empty())
        .map(|(pid, comm)| {
            let name = comm.rsplit('/').next().unwrap_or(comm).to_string();
            let argv = args
                .get(&pid)
                .filter(|a| !(a.starts_with('(') && a.ends_with(')')))
                .map(|a| a.split_whitespace().map(str::to_string).collect())
                .unwrap_or_default();
            Proc { comm: name, args: argv }
        })
        .collect()
}

/// Reads /proc once. Unreadable entries (other users, exited meanwhile) are skipped.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn snapshot() -> Vec<Proc> {
    use std::fs;
    let Ok(dir) = fs::read_dir("/proc") else { return Vec::new() };
    let mut out = Vec::new();
    for entry in dir.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let p = entry.path();
        let Ok(comm) = fs::read_to_string(p.join("comm")) else { continue };
        let args = fs::read(p.join("cmdline"))
            .map(|raw| {
                raw.split(|b| *b == 0)
                    .filter(|a| !a.is_empty())
                    .map(|a| String::from_utf8_lossy(a).into_owned())
                    .collect()
            })
            .unwrap_or_default();
        out.push(Proc { comm: comm.trim().to_string(), args });
    }
    out
}

/// What can keep a cache from being cleaned right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocker {
    /// A process whose name (`comm`, truncated to 15 bytes by the kernel) is one of these.
    Comm(&'static str, &'static [&'static str]),
    /// A gradle daemon: a `java` process running the daemon main class.
    Gradle,
    /// npm / pnpm / yarn / bun in the middle of an install.
    Installing(&'static str),
    /// macOS: any process run from inside one of these app bundles
    /// (`Visual Studio Code.app`), whatever its executable is called —
    /// VS Code's is a generic `Electron` or `Code`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Bundle(&'static str, &'static [&'static str]),
}

const INSTALL_VERBS: &[&str] = &["install", "i", "ci", "add", "update", "upgrade", "up"];

fn installing(manager: &str, p: &Proc) -> bool {
    let runner = matches!(p.comm.as_str(), "node" | "bun") || p.comm == manager;
    if !runner {
        return false;
    }
    let names_manager = p.args.iter().any(|a| {
        let file = a.rsplit(|c| c == '/' || (cfg!(windows) && c == '\\')).next().unwrap_or(a);
        file == manager || file.starts_with(&format!("{manager}-")) || file.starts_with(&format!("{manager}."))
    });
    names_manager && p.args.iter().any(|a| INSTALL_VERBS.contains(&a.as_str()))
}

impl Blocker {
    /// A sentence for the table, or None when nothing matching is running.
    pub fn hit(&self, procs: &[Proc]) -> Option<String> {
        match self {
            Blocker::Comm(label, comms) => procs
                .iter()
                .any(|p| comms.contains(&p.comm.as_str()))
                .then(|| format!("{label} is running")),
            Blocker::Gradle => procs
                .iter()
                .any(|p| {
                    (p.comm == "java" || (cfg!(windows) && p.comm == "javaw"))
                        && p.args.iter().any(|a| a.contains("GradleDaemon") || a.contains("gradle.launcher.daemon"))
                })
                .then(|| "a Gradle daemon is running".to_string()),
            Blocker::Installing(manager) => procs
                .iter()
                .any(|p| installing(manager, p))
                .then(|| format!("{manager} is installing")),
            Blocker::Bundle(label, bundles) => procs
                .iter()
                .any(|p| {
                    let line = p.args.join(" ");
                    bundles.iter().any(|b| line.contains(&format!("/{b}/Contents/")))
                })
                .then(|| format!("{label} is running")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(comm: &str, args: &[&str]) -> Proc {
        Proc { comm: comm.into(), args: args.iter().map(|a| a.to_string()).collect() }
    }

    #[test]
    fn matches_a_browser_by_comm() {
        let b = Blocker::Comm("Firefox", &["firefox", "firefox-bin"]);
        assert_eq!(b.hit(&[proc("bash", &[]), proc("firefox", &[])]).as_deref(), Some("Firefox is running"));
        assert!(b.hit(&[proc("bash", &[])]).is_none());
    }

    #[test]
    fn finds_a_gradle_daemon_among_java_processes() {
        let daemon = proc("java", &["java", "-cp", "x", "org.gradle.launcher.daemon.bootstrap.GradleDaemon"]);
        assert!(Blocker::Gradle.hit(&[proc("java", &["java", "-jar", "app.jar"])]).is_none());
        assert!(Blocker::Gradle.hit(&[daemon]).is_some());
    }

    #[test]
    fn installing_needs_the_manager_and_an_install_verb() {
        let install = proc("node", &["node", "/usr/lib/node_modules/npm/bin/npm-cli.js", "install"]);
        let run = proc("node", &["node", "/usr/lib/node_modules/npm/bin/npm-cli.js", "run", "dev"]);
        assert!(Blocker::Installing("npm").hit(&[install.clone()]).is_some());
        assert!(Blocker::Installing("npm").hit(&[run]).is_none());
        assert!(Blocker::Installing("pnpm").hit(&[install]).is_none());
        assert!(Blocker::Installing("yarn").hit(&[proc("yarn", &["yarn", "add", "left-pad"])]).is_some());
    }

    #[test]
    fn ps_output_joins_names_and_arguments_by_pid() {
        let comms = "    1 /sbin/launchd\n  412 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n  977 node\n 1200 /Applications/Visual Studio Code.app/Contents/MacOS/Electron\n 1300 loginwindow\n garbage\n";
        let args = "    1 /sbin/launchd\n  412 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome --flag\n  977 node /opt/homebrew/bin/npm install\n 1200 /Applications/Visual Studio Code.app/Contents/MacOS/Electron\n 1300 (loginwindow)\n";
        let procs = parse_ps(comms, args);
        assert_eq!(procs.len(), 5);
        assert_eq!(procs[1].comm, "Google Chrome");
        assert_eq!(procs[2].comm, "node");
        assert!(procs[4].args.is_empty(), "an unreadable argument list is no argument");
        assert_eq!(Blocker::Comm("Chrome", &["Google Chrome"]).hit(&procs).as_deref(), Some("Chrome is running"));
        assert_eq!(Blocker::Installing("npm").hit(&procs).as_deref(), Some("npm is installing"));
        let vscode = Blocker::Bundle("VS Code", &["Visual Studio Code.app"]);
        assert_eq!(vscode.hit(&procs).as_deref(), Some("VS Code is running"));
        assert!(vscode.hit(&procs[..2]).is_none());
        assert!(parse_ps("", "").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn installing_reads_windows_paths() {
        let install = proc("node", &[r"C:\Program Files\nodejs\node.exe", r"C:\Program Files\nodejs\node_modules\npm\bin\npm-cli.js", "ci"]);
        assert_eq!(Blocker::Installing("npm").hit(&[install]).as_deref(), Some("npm is installing"));
        let pnpm = proc("pnpm", &[r"C:\Users\me\AppData\Local\pnpm\pnpm.exe", "install"]);
        assert!(Blocker::Installing("pnpm").hit(&[pnpm]).is_some());
    }
}
