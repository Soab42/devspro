//! macOS: the Linux rule without `/proc`. Processes come from one `ps` run, open
//! files from one `lsof` run, and runs are ended with SIGTERM and then SIGKILL.
//!
//! A process belongs to a task when its stdout or stderr is the task's log — what
//! "Run now" gives its `sh -c` — or when it is a shell started with `-c` and a
//! command string naming the log: cron's wrapper, `/bin/sh -c "cd <dir> && <cmd> >>
//! <log> 2>&1"`. `lsof -a -u <uid> -d 1,2 -Fpfn` lists the user's processes' stdout
//! and stderr; only those two descriptors count, so an editor or `tail -f` holding
//! the log is never mistaken for a run. `ps` joins argv with spaces, so the shell
//! test reads the command line as words; the marker is a UUID path and can't be
//! split by that.
//!
//! Identity is (pid, `lstart`): a recycled pid is never signalled by mistake.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "macos")]
use super::{roots, Entry};
use crate::modules::memory::macos::parse_lstart;
#[cfg(target_os = "macos")]
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

const SHELLS: &[&str] = &["sh", "dash", "bash", "zsh"];

/// How long runs get to act on SIGTERM before SIGKILL, as on Linux.
#[cfg(target_os = "macos")]
const GRACE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Debug)]
struct Ident {
    pid: u32,
    start: u64,
}

#[derive(Debug)]
struct Proc {
    ident: Ident,
    parent: u32,
    state: char,
    args: String,
}

/// `scheduled-logs/<id>.log`, compared at the end of a path.
fn marker(id: &str) -> String {
    format!("scheduled-logs/{id}.log")
}

/// Ends every run of the task with its whole process tree. Returns how many runs
/// were found.
#[cfg(target_os = "macos")]
pub fn stop_runs(id: &str) -> usize {
    let marker = marker(id);
    let procs = snapshot();
    let logging = log_writers(&marker);
    let entries: Vec<Entry> = procs
        .iter()
        .map(|p| Entry {
            pid: p.ident.pid,
            parent: p.parent,
            matches: logging.contains(&p.ident.pid) || is_shell_command_naming(&p.args, &marker),
        })
        .collect();
    let roots = roots(&entries);

    // Gathered before anything is signalled: once a parent dies its children
    // re-parent to launchd and the tree can no longer be walked.
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in &procs {
        children.entry(p.parent).or_default().push(p.ident.pid);
    }
    let by_pid: HashMap<u32, Ident> = procs.iter().map(|p| (p.ident.pid, p.ident)).collect();
    let own = std::process::id();
    let mut targets: Vec<Ident> = Vec::new();
    let mut queue = roots.clone();
    while let Some(pid) = queue.pop() {
        if pid <= 1 || pid == own {
            continue;
        }
        if let Some(&ident) = by_pid.get(&pid) {
            if !targets.contains(&ident) {
                targets.push(ident);
                queue.extend(children.get(&pid).into_iter().flatten());
            }
        }
    }

    for t in &targets {
        // SAFETY: plain syscall on a pid; a stale one is guarded by the start time at snapshot.
        unsafe { libc::kill(t.pid as i32, libc::SIGTERM) };
    }
    let deadline = Instant::now() + GRACE;
    while Instant::now() < deadline && targets.iter().any(alive) {
        std::thread::sleep(Duration::from_millis(100));
    }
    for t in targets.iter().filter(|t| alive(t)) {
        // Re-checked just above; the window left is the time between.
        // SAFETY: as above.
        unsafe { libc::kill(t.pid as i32, libc::SIGKILL) };
    }
    roots.len()
}

#[cfg(target_os = "macos")]
fn run(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const PS_FIELDS: &str = "pid=,ppid=,state=,lstart=,args=";

#[cfg(target_os = "macos")]
fn snapshot() -> Vec<Proc> {
    parse_ps(&run("/bin/ps", &["-axww", "-o", PS_FIELDS]))
}

/// Still running: present, not a zombie awaiting its parent, same start time.
#[cfg(target_os = "macos")]
fn alive(t: &Ident) -> bool {
    parse_ps(&run("/bin/ps", &["-ww", "-o", PS_FIELDS, "-p", &t.pid.to_string()]))
        .first()
        .is_some_and(|p| p.ident == *t && p.state != 'Z')
}

/// Pids whose stdout or stderr is the task's log.
#[cfg(target_os = "macos")]
fn log_writers(marker: &str) -> HashSet<u32> {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() }.to_string();
    parse_lsof_writers(&run("/usr/sbin/lsof", &["-n", "-P", "-w", "-a", "-u", &uid, "-d", "1,2", "-Fpfn"]), marker)
}

/// `ps -o pid=,ppid=,state=,lstart=,args=` lines: three words, five of `lstart`
/// (C locale), then the command line.
fn parse_ps(raw: &str) -> Vec<Proc> {
    raw.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid: u32 = words.next()?.parse().ok()?;
            let parent: u32 = words.next()?.parse().ok()?;
            let state = words.next()?.chars().next()?;
            let lstart: Vec<&str> = words.by_ref().take(5).collect();
            let start = parse_lstart(&lstart)?;
            let args = words.collect::<Vec<_>>().join(" ");
            Some(Proc { ident: Ident { pid, start }, parent, state, args })
        })
        .collect()
}

/// `lsof -F pfn` output: `p<pid>` starts a process, then `f<fd>` / `n<name>`
/// pairs for its files.
fn parse_lsof_writers(raw: &str, marker: &str) -> HashSet<u32> {
    let mut found = HashSet::new();
    let mut pid: Option<u32> = None;
    let mut fd_ok = false;
    for line in raw.lines() {
        match line.split_at_checked(1) {
            Some(("p", v)) => {
                pid = v.parse().ok();
                fd_ok = false;
            }
            Some(("f", v)) => fd_ok = v == "1" || v == "2",
            Some(("n", v)) => {
                if let Some(pid) = pid.filter(|_| fd_ok && Path::new(v).ends_with(marker)) {
                    found.insert(pid);
                }
            }
            _ => {}
        }
    }
    found
}

fn is_shell_command_naming(args: &str, marker: &str) -> bool {
    let mut words = args.split_whitespace();
    let shell = words.next().and_then(|a| Path::new(a).file_name()).and_then(|n| n.to_str());
    shell.is_some_and(|s| SHELLS.contains(&s)) && args.split_whitespace().any(|a| a == "-c") && args.contains(marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b9c0e57-5d0a-4b8e-9c55-0f1f6f0b1a11";

    #[test]
    fn ps_lines_with_spaces_in_the_command() {
        let raw = "  501     1 Ss   Wed Dec  2 10:11:12 2026     /bin/sh -c cd '/Users/me/my site' && php artisan queue:work >> '/Users/me/Library/Application Support/devspro/scheduled-logs/x.log' 2>&1\n  502   501 S    Wed Dec  2 10:11:13 2026     php artisan queue:work\n garbage\n";
        let procs = parse_ps(raw);
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].ident, Ident { pid: 501, start: 20261202101112 });
        assert_eq!((procs[1].parent, procs[1].state), (501, 'S'));
        assert!(procs[0].args.starts_with("/bin/sh -c cd '/Users/me/my site'"));
    }

    #[test]
    fn cron_shaped_shells_naming_the_log_match() {
        let marker = marker(ID);
        let cron = format!("/bin/sh -c cd '/Users/me/site' && sleep 60 >> '/Users/me/Library/Application Support/devspro/scheduled-logs/{ID}.log' 2>&1");
        assert!(is_shell_command_naming(&cron, &marker));
        assert!(!is_shell_command_naming(&cron.replacen("-c", "-x", 1), &marker));
        assert!(!is_shell_command_naming(&format!("tail -f /x/scheduled-logs/{ID}.log"), &marker));
        assert!(!is_shell_command_naming("/bin/sh -c sleep 60", &marker));
    }

    #[test]
    fn only_stdout_and_stderr_on_the_log_count() {
        let marker = marker(ID);
        let log = format!("/Users/me/Library/Application Support/devspro/scheduled-logs/{ID}.log");
        let raw = format!("p501\nf1\nn{log}\nf2\nn{log}\np600\nf1\nn/dev/ttys001\nf2\nn{log}\np700\nf1\nn/dev/null\np800\nf2\nn/tmp/other/scheduled-logs/{ID}.log.bak\n");
        let found = parse_lsof_writers(&raw, &marker);
        assert_eq!(found, HashSet::from([501, 600]));
        assert!(parse_lsof_writers("", &marker).is_empty());
    }
}
