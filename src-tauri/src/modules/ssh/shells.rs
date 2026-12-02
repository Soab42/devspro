//! Which shell a local terminal runs, and in which folder.
//!
//! Every local terminal — the side dock, the Terminal page, a popped-out
//! window — starts through `pty.rs`'s `build_command`, which asks `resolve`
//! here. With nothing set in Settings the answer is exactly what it always was:
//! the system default shell (`windows_shell` / `$SHELL -l`) in the home folder.
//!
//! What the user picks is kept in the `settings` table (so it travels with a
//! backup): a shell, its arguments and a start folder for local terminals, and
//! a start folder for AI agents. Anything that no longer exists falls back to
//! the default, and says so in the terminal rather than failing to open.

use rusqlite::Connection;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// `""` (or absent): the system default. Otherwise a detected shell's id, or `custom`.
pub const SHELL_KEY: &str = "terminal.shell";
/// The program run when `SHELL_KEY` is `custom`.
pub const SHELL_PROGRAM_KEY: &str = "terminal.shell_program";
/// Extra arguments, replacing the shell's own defaults when not empty.
pub const SHELL_ARGS_KEY: &str = "terminal.shell_args";
/// `home` (or absent), `last` or `custom`.
pub const START_KEY: &str = "terminal.start";
pub const START_DIR_KEY: &str = "terminal.start_dir";
/// The folder the side terminal was last seen in, for `START_KEY` = `last`.
pub const LAST_DIR_KEY: &str = "terminal.last_dir";

pub const CUSTOM: &str = "custom";

/// A shell found on this machine, for the Settings dropdown and the dock's
/// "new terminal with…" menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShellOption {
    pub id: String,
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
}

/// What the user saved, read once per terminal start.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TerminalSettings {
    pub shell: String,
    pub shell_program: String,
    pub shell_args: String,
    pub start: String,
    pub start_dir: String,
    pub last_dir: String,
}

impl TerminalSettings {
    pub fn read(conn: &Connection) -> Self {
        let get = |key| crate::modules::settings::get(conn, key).unwrap_or_default();
        TerminalSettings {
            shell: get(SHELL_KEY),
            shell_program: get(SHELL_PROGRAM_KEY),
            shell_args: get(SHELL_ARGS_KEY),
            start: get(START_KEY),
            start_dir: get(START_DIR_KEY),
            last_dir: get(LAST_DIR_KEY),
        }
    }
}

/// The program, arguments and folder a local terminal starts with, plus what
/// to tell the user when a saved choice could not be honoured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub notices: Vec<String>,
}

/// Where the lookups `resolve` needs come from: the real machine in the app,
/// fixed answers in tests.
pub trait ShellLookup {
    /// The system default shell: today's behaviour.
    fn system_default(&self) -> (String, Vec<String>);
    /// A detected shell by id, when it is installed here.
    fn find(&self, id: &str) -> Option<ShellOption>;
    /// Whether a custom program can be started (an existing file, or a name on PATH).
    fn runnable(&self, program: &str) -> bool;
}

/// Picks the shell and folder for a new local terminal.
///
/// `requested` is a shell id chosen for this one terminal (the dock's menu);
/// otherwise the saved default applies. A saved or requested shell that isn't
/// here any more, and a start folder that is gone, fall back to the system
/// default and the home folder, with a notice each.
pub fn resolve(settings: &TerminalSettings, requested: Option<&str>, home: &Path, lookup: &dyn ShellLookup) -> Launch {
    let mut notices = Vec::new();
    let requested = requested.map(str::trim).filter(|s| !s.is_empty());
    let choice = requested.unwrap_or(settings.shell.trim());

    let (program, default_args) = if choice.is_empty() {
        lookup.system_default()
    } else if choice == CUSTOM {
        let program = settings.shell_program.trim();
        if !program.is_empty() && lookup.runnable(program) {
            (program.to_string(), Vec::new())
        } else {
            notices.push(if program.is_empty() {
                "No custom shell program is set in Settings, so the default shell started instead.".to_string()
            } else {
                format!("The shell \"{program}\" set in Settings wasn't found, so the default shell started instead.")
            });
            lookup.system_default()
        }
    } else {
        match lookup.find(choice) {
            Some(shell) => (shell.program, shell.args),
            None => {
                notices.push(format!(
                    "The shell \"{choice}\" set in Settings isn't installed any more, so the default shell started instead."
                ));
                lookup.system_default()
            }
        }
    };

    // Saved arguments replace the shell's own, but only for the saved default
    // shell: a different one picked from the dock's menu keeps its defaults,
    // since `-NoLogo` means nothing to cmd and `--login` nothing to PowerShell.
    let use_saved_args = requested.is_none_or(|r| r == settings.shell.trim()) && notices.is_empty();
    let args = match split_args(&settings.shell_args) {
        saved if use_saved_args && !saved.is_empty() => saved,
        _ => default_args,
    };

    let cwd = match settings.start.trim() {
        "custom" => folder_or_home(&settings.start_dir, home, "start folder", &mut notices),
        "last" => {
            // Nothing remembered yet is the normal first run, not a problem.
            if settings.last_dir.trim().is_empty() {
                home.to_path_buf()
            } else {
                folder_or_home(&settings.last_dir, home, "last used folder", &mut notices)
            }
        }
        _ => home.to_path_buf(),
    };

    Launch { program, args, cwd, notices }
}

fn folder_or_home(dir: &str, home: &Path, what: &str, notices: &mut Vec<String>) -> PathBuf {
    let dir = dir.trim();
    let path = PathBuf::from(dir);
    if !dir.is_empty() && path.is_dir() {
        path
    } else {
        notices.push(if dir.is_empty() {
            format!("No {what} is set in Settings, so the terminal started in your home folder.")
        } else {
            format!("The {what} \"{dir}\" doesn't exist any more, so the terminal started in your home folder.")
        });
        home.to_path_buf()
    }
}

/// Splits an argument string the way a shell would for plain cases: on
/// whitespace, with `"…"` and `'…'` keeping spaces inside one argument.
pub fn split_args(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_arg = false;
    let mut quote: Option<char> = None;
    for c in raw.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                in_arg = true;
            }
            None if c.is_whitespace() => {
                if in_arg {
                    args.push(std::mem::take(&mut current));
                    in_arg = false;
                }
            }
            None => {
                current.push(c);
                in_arg = true;
            }
        }
    }
    if in_arg {
        args.push(current);
    }
    args
}

/// A line written to the terminal before the shell starts, dimmed yellow so
/// it reads as DevsPro talking rather than the shell.
pub fn notice_line(text: &str) -> String {
    format!("\x1b[33m{text}\x1b[0m\r\n")
}

/* ------------------------------------------------------------ the machine -- */

/// Lookups against this machine.
pub struct System;

impl ShellLookup for System {
    fn system_default(&self) -> (String, Vec<String>) {
        #[cfg(windows)]
        return super::pty::windows_shell();
        #[cfg(not(any(windows, target_os = "macos")))]
        return super::pty::local_shell(std::env::var("SHELL").ok().as_deref());
        // loginwindow normally hands apps `$SHELL`; when it's missing, the user
        // record's login shell (what `dscl . -read /Users/$USER UserShell` shows)
        // is used rather than falling back to `/bin/sh` — zsh on a stock Mac.
        #[cfg(target_os = "macos")]
        return super::pty::local_shell(
            std::env::var("SHELL").ok().filter(|s| !s.trim().is_empty()).or_else(passwd_shell).as_deref(),
        );
    }

    fn find(&self, id: &str) -> Option<ShellOption> {
        platform::find(id)
    }

    fn runnable(&self, program: &str) -> bool {
        Path::new(program).is_file() || crate::modules::tools::program(program).is_some()
    }
}

/// The login shell in this user's account record (`pw_shell`).
#[cfg(target_os = "macos")]
fn passwd_shell() -> Option<String> {
    // SAFETY: getpwuid returns a pointer into static storage or null; it is read
    // at once, before any other passwd call on this thread could replace it.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_shell.is_null() {
            return None;
        }
        let shell = std::ffi::CStr::from_ptr((*pw).pw_shell).to_string_lossy().into_owned();
        (!shell.is_empty()).then_some(shell)
    }
}

/// Every shell found on this machine, in the order the dropdown lists them.
pub fn detect() -> Vec<ShellOption> {
    platform::candidates().into_iter().filter_map(|id| platform::find(&id)).collect()
}

#[cfg(windows)]
mod platform {
    use super::ShellOption;
    use std::path::PathBuf;

    pub fn candidates() -> Vec<String> {
        ["pwsh", "powershell", "cmd", "git-bash", "wsl", "nu"].iter().map(|s| s.to_string()).collect()
    }

    fn system32() -> PathBuf {
        std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("System32")
    }

    fn existing(path: PathBuf) -> Option<String> {
        path.is_file().then(|| path.to_string_lossy().into_owned())
    }

    /// Git for Windows' bash: beside the `git` on PATH (`<git>\cmd\git.exe` →
    /// `<git>\bin\bash.exe`), else the standard install folders.
    fn git_bash() -> Option<String> {
        let beside_git = crate::modules::tools::program("git").and_then(|git| {
            let root = PathBuf::from(git).parent()?.parent()?.to_path_buf();
            existing(root.join(r"bin\bash.exe"))
        });
        beside_git.or_else(|| {
            ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"].iter().find_map(|var| {
                let base = PathBuf::from(std::env::var_os(var)?);
                let sub = if *var == "LOCALAPPDATA" { r"Programs\Git\bin\bash.exe" } else { r"Git\bin\bash.exe" };
                existing(base.join(sub))
            })
        })
    }

    pub fn find(id: &str) -> Option<ShellOption> {
        let shell = |label: &str, program: String, args: &[&str]| ShellOption {
            id: id.to_string(),
            label: label.to_string(),
            program,
            args: args.iter().map(|a| a.to_string()).collect(),
        };
        match id {
            "pwsh" => crate::modules::tools::program("pwsh").map(|p| shell("PowerShell 7", p, &["-NoLogo"])),
            "powershell" => existing(system32().join(r"WindowsPowerShell\v1.0\powershell.exe"))
                .map(|p| shell("Windows PowerShell", p, &["-NoLogo"])),
            "cmd" => std::env::var("ComSpec")
                .ok()
                .and_then(|p| existing(PathBuf::from(p)))
                .or_else(|| existing(system32().join("cmd.exe")))
                .map(|p| shell("Command Prompt", p, &[])),
            "git-bash" => git_bash().map(|p| shell("Git Bash", p, &["--login", "-i"])),
            "wsl" => existing(system32().join("wsl.exe")).map(|p| shell("WSL", p, &[])),
            "nu" => crate::modules::tools::program("nu").map(|p| shell("Nushell", p, &[])),
            _ => None,
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::ShellOption;
    use std::path::Path;

    /// The login shells listed in `/etc/shells`, each once.
    pub fn candidates() -> Vec<String> {
        let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        let mut seen = Vec::new();
        for line in listed.lines().map(str::trim) {
            if line.starts_with('/') && !seen.iter().any(|s| s == line) {
                seen.push(line.to_string());
            }
        }
        seen
    }

    /// Ids are the shell's path: `/usr/bin/zsh`.
    pub fn find(id: &str) -> Option<ShellOption> {
        let path = Path::new(id);
        if !id.starts_with('/') || !path.is_file() {
            return None;
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(ShellOption {
            id: id.to_string(),
            label: format!("{name} ({id})"),
            program: id.to_string(),
            args: vec!["-l".to_string()],
        })
    }
}

/* ---------------------------------------------------------------- commands -- */

/// The shells found on this machine, and what "System default" starts.
#[derive(Debug, Serialize)]
pub struct ShellList {
    pub shells: Vec<ShellOption>,
    /// The program the system default runs, for the dropdown's label.
    pub default_program: String,
    pub default_args: Vec<String>,
}

#[tauri::command(async)]
pub fn terminal_shells() -> ShellList {
    let (default_program, default_args) = System.system_default();
    ShellList { shells: detect(), default_program, default_args }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        installed: Vec<ShellOption>,
    }

    impl ShellLookup for Fake {
        fn system_default(&self) -> (String, Vec<String>) {
            ("default-shell".to_string(), vec!["-d".to_string()])
        }
        fn find(&self, id: &str) -> Option<ShellOption> {
            self.installed.iter().find(|s| s.id == id).cloned()
        }
        fn runnable(&self, program: &str) -> bool {
            program == "/opt/fish"
        }
    }

    fn fake() -> Fake {
        Fake {
            installed: vec![
                ShellOption { id: "pwsh".into(), label: "PowerShell 7".into(), program: "pwsh.exe".into(), args: vec!["-NoLogo".into()] },
                ShellOption { id: "cmd".into(), label: "Command Prompt".into(), program: "cmd.exe".into(), args: vec![] },
            ],
        }
    }

    fn home() -> PathBuf {
        std::env::temp_dir()
    }

    #[test]
    fn nothing_saved_keeps_todays_behaviour() {
        let launch = resolve(&TerminalSettings::default(), None, &home(), &fake());
        assert_eq!(launch.program, "default-shell");
        assert_eq!(launch.args, vec!["-d"]);
        assert_eq!(launch.cwd, home());
        assert!(launch.notices.is_empty());
    }

    #[test]
    fn a_saved_shell_starts_with_its_own_arguments() {
        let settings = TerminalSettings { shell: "pwsh".into(), ..Default::default() };
        let launch = resolve(&settings, None, &home(), &fake());
        assert_eq!((launch.program.as_str(), launch.args), ("pwsh.exe", vec!["-NoLogo".to_string()]));
        assert!(launch.notices.is_empty());
    }

    #[test]
    fn saved_arguments_replace_the_defaults_of_the_saved_shell_only() {
        let settings = TerminalSettings { shell: "pwsh".into(), shell_args: "-NoLogo -NoProfile \"-Command x y\"".into(), ..Default::default() };
        let saved = resolve(&settings, None, &home(), &fake());
        assert_eq!(saved.args, vec!["-NoLogo", "-NoProfile", "-Command x y"]);
        // Picking cmd from the dock's menu doesn't hand it PowerShell's flags.
        let other = resolve(&settings, Some("cmd"), &home(), &fake());
        assert_eq!(other.program, "cmd.exe");
        assert!(other.args.is_empty());
    }

    #[test]
    fn a_requested_shell_wins_over_the_saved_one() {
        let settings = TerminalSettings { shell: "pwsh".into(), ..Default::default() };
        assert_eq!(resolve(&settings, Some("cmd"), &home(), &fake()).program, "cmd.exe");
    }

    #[test]
    fn a_missing_shell_falls_back_with_a_notice() {
        let settings = TerminalSettings { shell: "git-bash".into(), shell_args: "--login".into(), ..Default::default() };
        let launch = resolve(&settings, None, &home(), &fake());
        assert_eq!(launch.program, "default-shell");
        // The saved arguments belonged to the missing shell.
        assert_eq!(launch.args, vec!["-d"]);
        assert_eq!(launch.notices.len(), 1);
        assert!(launch.notices[0].contains("git-bash"), "{:?}", launch.notices);
    }

    #[test]
    fn a_custom_program_runs_when_it_exists_and_falls_back_when_not() {
        let mut settings = TerminalSettings { shell: CUSTOM.into(), shell_program: "/opt/fish".into(), ..Default::default() };
        let launch = resolve(&settings, None, &home(), &fake());
        assert_eq!(launch.program, "/opt/fish");
        assert!(launch.notices.is_empty());

        settings.shell_program = "/nowhere/fish".into();
        let launch = resolve(&settings, None, &home(), &fake());
        assert_eq!(launch.program, "default-shell");
        assert!(launch.notices[0].contains("/nowhere/fish"));

        settings.shell_program = "  ".into();
        assert_eq!(resolve(&settings, None, &home(), &fake()).notices.len(), 1);
    }

    #[test]
    fn start_folder_custom_last_and_their_fallbacks() {
        let dir = std::env::temp_dir().join(format!("devspro-shells-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir_s = dir.to_string_lossy().into_owned();
        let elsewhere = PathBuf::from("/definitely/not/here");

        let custom = TerminalSettings { start: "custom".into(), start_dir: dir_s.clone(), ..Default::default() };
        assert_eq!(resolve(&custom, None, &elsewhere, &fake()).cwd, dir);

        let gone = TerminalSettings { start: "custom".into(), start_dir: "/definitely/gone".into(), ..Default::default() };
        let launch = resolve(&gone, None, &home(), &fake());
        assert_eq!(launch.cwd, home());
        assert!(launch.notices[0].contains("/definitely/gone"));

        let last = TerminalSettings { start: "last".into(), last_dir: dir_s, ..Default::default() };
        assert_eq!(resolve(&last, None, &elsewhere, &fake()).cwd, dir);

        // Nothing remembered yet: home, quietly.
        let first_run = TerminalSettings { start: "last".into(), ..Default::default() };
        let launch = resolve(&first_run, None, &home(), &fake());
        assert_eq!(launch.cwd, home());
        assert!(launch.notices.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_args_handles_quotes_and_spacing() {
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("  -l   -i "), vec!["-l", "-i"]);
        assert_eq!(split_args(r#"--rcfile "C:\My Files\rc" 'a b'"#), vec!["--rcfile", r"C:\My Files\rc", "a b"]);
        assert_eq!(split_args(r#"-c """#), vec!["-c", ""]);
    }

    #[test]
    fn settings_round_trip_through_the_table() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);").unwrap();
        conn.execute("INSERT INTO settings (key, value) VALUES (?1, 'cmd'), (?2, 'last')", (SHELL_KEY, START_KEY)).unwrap();
        let read = TerminalSettings::read(&conn);
        assert_eq!(read.shell, "cmd");
        assert_eq!(read.start, "last");
        assert_eq!(read.start_dir, "");
    }

    /// Whatever this machine has, every detected shell resolves by its own id.
    #[test]
    fn detected_shells_are_found_again_by_id() {
        for shell in detect() {
            assert_eq!(System.find(&shell.id), Some(shell.clone()), "{}", shell.id);
        }
    }
}
