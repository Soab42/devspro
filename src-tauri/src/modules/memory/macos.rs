//! macOS sources for the Memory module: everything `procfs` reads from `/proc` on
//! Linux, read here from `ps`, `sysctl` and `vm_stat` instead. macOS has no `/proc`,
//! and these are the stable, unprivileged command-line views of the same counters.
//!
//! One scan is two `ps` runs over every process:
//! - `ps -axww -o pid=,ppid=,ruid=,rss=,time=,state=,lstart=,comm=` for the figures.
//!   `comm` goes last because on macOS it is the executable's full path, which may
//!   hold spaces (`/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`);
//!   `lstart` is always five words in the C locale, which every run forces.
//! - `ps -axww -o pid=,args=` for the command lines, joined back on pid.
//!
//! What `Proc` means on this side:
//! - `start_time` is `lstart` folded into the number `YYYYMMDDhhmmss` (local time).
//!   Together with the pid it names one process: a pid reused within the same second
//!   is the only thing it can't tell apart. It stays well under 2^53, so it survives
//!   the trip through JavaScript for the full reset.
//! - `ticks` is `time` (user + system CPU) in hundredths of a second, so `CLK_TCK`
//!   stays 100.
//! - `comm` and `exe_name` are the basename of `comm`'s path, never cut short.
//! - `cmdline` is `args`; for another user's process macOS may show only the name.
//!
//! The parsers are pure functions over the commands' output, compiled everywhere so
//! the tests run on every platform; only the readers at the bottom are macOS-only.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use super::procfs::Proc;
use std::collections::HashMap;

/// The figures columns, in the order `parse_ps_line` reads them.
pub const PS_FIELDS: &str = "pid=,ppid=,ruid=,rss=,time=,state=,lstart=,comm=";

/// `time` as macOS prints it — `[[dd-]hh:]mm:ss.ss`, in practice `M:SS.ss` with
/// minutes running past 59 — in hundredths of a second.
pub fn parse_cpu_time(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let (days, rest) = match raw.split_once('-') {
        Some((d, rest)) => (d.parse::<u64>().ok()?, rest),
        None => (0, raw),
    };
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let (secs, frac) = match parts.last()?.split_once(['.', ',']) {
        Some((s, f)) => (s, f),
        None => (*parts.last()?, ""),
    };
    let secs: u64 = secs.parse().ok()?;
    let hundredths: u64 = match frac.len() {
        0 => 0,
        1 => frac.parse::<u64>().ok()? * 10,
        _ => frac[..2].parse().ok()?,
    };
    let mut whole = 0u64;
    for p in &parts[..parts.len() - 1] {
        whole = whole * 60 + p.parse::<u64>().ok()?;
    }
    Some(((days * 24 * 3600) + whole * 60 + secs) * 100 + hundredths)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `lstart` in the C locale — `Wed Dec  2 10:11:12 2026`, already split into its five
/// words — as `YYYYMMDDhhmmss`.
pub fn parse_lstart(words: &[&str]) -> Option<u64> {
    let [_weekday, month, day, clock, year] = words else {
        return None;
    };
    let month = MONTHS.iter().position(|m| m == month)? as u64 + 1;
    let day: u64 = day.parse().ok()?;
    let year: u64 = year.parse().ok()?;
    let mut hms = clock.split(':').map(|v| v.parse::<u64>().ok());
    let (h, m, s) = (hms.next()??, hms.next()??, hms.next()??);
    if hms.next().is_some() || !(1..=31).contains(&day) || h > 23 || m > 59 || s > 60 {
        return None;
    }
    Some(((((year * 100 + month) * 100 + day) * 100 + h) * 100 + m) * 100 + s)
}

/// The first `n` whitespace-separated words of `line`, and the rest of it trimmed
/// (which may itself hold spaces).
fn split_words(line: &str, n: usize) -> Option<(Vec<&str>, &str)> {
    let mut words = Vec::with_capacity(n);
    let mut rest = line.trim_start();
    for _ in 0..n {
        let end = rest.find(char::is_whitespace)?;
        words.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    Some((words, rest.trim_end()))
}

/// The last path component, so `/usr/sbin/sshd` and `sshd` both give `sshd`.
fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// One line of the figures run (see `PS_FIELDS`). The command line is filled in
/// from the `args` run afterwards; until then it is `comm`.
pub fn parse_ps_line(line: &str) -> Option<Proc> {
    // pid ppid ruid rss time state + five words of lstart, then comm.
    let (w, comm_path) = split_words(line, 11)?;
    let pid: u32 = w[0].parse().ok()?;
    let ppid: u32 = w[1].parse().ok()?;
    let uid: Option<u32> = w[2].parse().ok();
    let rss_kb: u64 = w[3].parse().unwrap_or(0);
    let ticks = parse_cpu_time(w[4]).unwrap_or(0);
    let state = w[5].chars().next().unwrap_or('?');
    let start_time = parse_lstart(&w[6..11])?;
    if comm_path.is_empty() {
        return None;
    }
    let comm = basename(comm_path).to_string();
    Some(Proc {
        pid,
        ppid,
        comm: comm.clone(),
        state,
        ticks,
        start_time,
        uid,
        rss_kb,
        cmdline: comm_path.to_string(),
        exe_name: comm,
    })
}

/// `ps -o pid=,args=` output, by pid.
pub fn parse_args(raw: &str) -> HashMap<u32, String> {
    raw.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (pid, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            Some((pid.parse().ok()?, args.trim().to_string()))
        })
        .collect()
}

/// Both runs together: the figures, with each process's command line from `args`
/// where it has one. pid 0 (`kernel_task`) is left out, as it never shows in
/// Linux's `/proc` either.
pub fn parse_scan(figures: &str, args: &str) -> Vec<Proc> {
    let args = parse_args(args);
    let mut procs: Vec<Proc> = figures
        .lines()
        .filter_map(parse_ps_line)
        .filter(|p| p.pid != 0)
        .map(|mut p| {
            if let Some(a) = args.get(&p.pid).filter(|a| !a.is_empty()) {
                p.cmdline = a.clone();
            }
            p
        })
        .collect();
    procs.sort_unstable_by_key(|p| p.pid);
    procs
}

/// `vm_stat`'s page size (from its header) and counters, by label.
pub fn parse_vm_stat(raw: &str) -> (Option<u64>, HashMap<String, u64>) {
    let mut page_size = None;
    let mut counters = HashMap::new();
    for line in raw.lines() {
        if let Some(rest) = line.split("page size of ").nth(1) {
            page_size = rest.split_whitespace().next().and_then(|v| v.parse().ok());
            continue;
        }
        let Some((label, value)) = line.rsplit_once(':') else {
            continue;
        };
        if let Ok(v) = value.trim().trim_end_matches('.').parse::<u64>() {
            counters.insert(label.trim().trim_matches('"').to_string(), v);
        }
    }
    (page_size, counters)
}

/// RAM in kB from `hw.memsize` (bytes) and `vm_stat`. "Available" is what Activity
/// Monitor leaves out of "Memory Used": used is app memory (anonymous pages less the
/// purgeable ones) plus wired plus what the compressor occupies. File cache and
/// purgeable memory count as available, as `MemAvailable` counts reclaimable cache on
/// Linux. Systems whose `vm_stat` lacks "Anonymous pages" fall back to free +
/// inactive + speculative + purgeable.
pub fn available_kb(total_bytes: u64, vm_stat: &str, fallback_page_size: Option<u64>) -> u64 {
    let (header_page, c) = parse_vm_stat(vm_stat);
    let Some(page) = header_page.or(fallback_page_size).filter(|p| *p > 0) else {
        return 0;
    };
    let get = |k: &str| c.get(k).copied().unwrap_or(0);
    let available_pages = match c.get("Anonymous pages") {
        Some(&anon) => {
            let used = anon.saturating_sub(get("Pages purgeable")) + get("Pages wired down") + get("Pages occupied by compressor");
            (total_bytes / page).saturating_sub(used)
        }
        None => get("Pages free") + get("Pages inactive") + get("Pages speculative") + get("Pages purgeable"),
    };
    (available_pages * page / 1024).min(total_bytes / 1024)
}

/// One `vm.swapusage` figure, `1024.50M`, in kB.
fn parse_size_kb(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let (num, mult) = match raw.chars().last()? {
        'K' | 'k' => (&raw[..raw.len() - 1], 1.0),
        'M' | 'm' => (&raw[..raw.len() - 1], 1024.0),
        'G' | 'g' => (&raw[..raw.len() - 1], 1024.0 * 1024.0),
        'T' | 't' => (&raw[..raw.len() - 1], 1024.0 * 1024.0 * 1024.0),
        _ => (raw, 1.0 / 1024.0),
    };
    let value: f64 = num.parse().ok()?;
    Some((value * mult).round() as u64)
}

/// `sysctl -n vm.swapusage` — `total = 2048.00M  used = 1024.50M  free = 1023.50M
/// (encrypted)` — as (total, free) in kB.
pub fn parse_swapusage(raw: &str) -> (u64, u64) {
    let field = |key: &str| {
        raw.split(key)
            .nth(1)
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(parse_size_kb)
    };
    let total = field("total").unwrap_or(0);
    let free = match (field("free"), field("used")) {
        (Some(free), _) => free,
        (None, Some(used)) => total.saturating_sub(used),
        _ => total,
    };
    (total, free.min(total))
}

/// Strings in an AppleScript string literal: backslash and double quote escaped,
/// line breaks flattened (a literal can't span lines in `-e`).
pub fn applescript_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `launchctl print system/<label>` reports a running job with a `state = running`
/// line (indented under the job). Anything else — not loaded, waiting, exited — is off.
pub fn launchd_running(print_output: &str) -> bool {
    print_output.lines().any(|l| {
        let l = l.trim();
        l.strip_prefix("state")
            .map(|r| r.trim_start())
            .and_then(|r| r.strip_prefix('='))
            .is_some_and(|r| r.trim() == "running")
    })
}

#[cfg(target_os = "macos")]
pub use io::*;

#[cfg(target_os = "macos")]
mod io {
    use super::*;
    use crate::modules::memory::procfs::MemInfoKb;
    use std::collections::HashSet;
    use std::process::{Command, Stdio};

    /// A `ps` / `sysctl` / `vm_stat` run in the C locale (month names, decimal point),
    /// its stdout as text; `None` when it couldn't run. `ps -p` of a gone pid exits 1
    /// with no output, which reads as empty text.
    fn run(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Every process, in pid order.
    pub fn scan() -> Vec<Proc> {
        let Some(figures) = run("/bin/ps", &["-axww", "-o", PS_FIELDS]) else {
            return Vec::new();
        };
        let args = run("/bin/ps", &["-axww", "-o", "pid=,args="]).unwrap_or_default();
        parse_scan(&figures, &args)
    }

    /// One process, or `None` when it's gone. Its parent is read too.
    pub fn read_proc(pid: u32) -> Option<Proc> {
        let pid_arg = pid.to_string();
        let figures = run("/bin/ps", &["-ww", "-o", PS_FIELDS, "-p", &pid_arg])?;
        let args = run("/bin/ps", &["-ww", "-o", "pid=,args=", "-p", &pid_arg]).unwrap_or_default();
        parse_scan(&figures, &args).into_iter().find(|p| p.pid == pid)
    }

    /// Just the start time — the identity re-read right before a signal.
    pub fn read_start_time(pid: u32) -> Option<u64> {
        let out = run("/bin/ps", &["-o", "lstart=", "-p", &pid.to_string()])?;
        let words: Vec<&str> = out.split_whitespace().collect();
        parse_lstart(&words)
    }

    /// The real uid DevsPro runs as.
    pub fn my_uid() -> Option<u32> {
        // SAFETY: getuid has no preconditions and cannot fail.
        Some(unsafe { libc::getuid() })
    }

    fn sysctl(name: &str) -> Option<String> {
        run("/usr/sbin/sysctl", &["-n", name]).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    pub fn read_meminfo() -> MemInfoKb {
        let Some(total_bytes) = sysctl("hw.memsize").and_then(|v| v.parse::<u64>().ok()) else {
            return MemInfoKb::default();
        };
        let page_size = sysctl("hw.pagesize").and_then(|v| v.parse().ok());
        let vm_stat = run("/usr/bin/vm_stat", &[]).unwrap_or_default();
        let (swap_total, swap_free) = sysctl("vm.swapusage").map(|s| parse_swapusage(&s)).unwrap_or((0, 0));
        MemInfoKb {
            total: total_bytes / 1024,
            available: available_kb(total_bytes, &vm_stat, page_size),
            swap_total,
            swap_free,
        }
    }

    /// Catalog services are launchd labels in the system domain; one
    /// `launchctl print` each (reading needs no privileges).
    pub fn active_services(labels: &[&str]) -> HashSet<String> {
        labels
            .iter()
            .filter(|label| {
                run("/bin/launchctl", &["print", &format!("system/{label}")]).is_some_and(|out| launchd_running(&out))
            })
            .map(|label| label.to_string())
            .collect()
    }

    /// A Notification Center banner, best effort.
    pub fn notify(title: &str, body: &str) {
        let script = format!(
            "display notification {} with title {}",
            applescript_string(body),
            applescript_string(title)
        );
        let child = Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = child {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::memory::procfs::MemInfoKb;

    #[test]
    fn cpu_time_in_hundredths() {
        assert_eq!(parse_cpu_time("0:00.03"), Some(3));
        assert_eq!(parse_cpu_time("  12:34.56"), Some((12 * 60 + 34) * 100 + 56));
        assert_eq!(parse_cpu_time("1234:05.70"), Some((1234 * 60 + 5) * 100 + 70));
        assert_eq!(parse_cpu_time("1:02:03.45"), Some((3600 + 2 * 60 + 3) * 100 + 45));
        assert_eq!(parse_cpu_time("2-01:00:00.00"), Some((2 * 86400 + 3600) * 100));
        assert_eq!(parse_cpu_time("0:07"), Some(700));
        assert_eq!(parse_cpu_time("garbage"), None);
    }

    #[test]
    fn lstart_folds_into_a_sortable_number() {
        let words: Vec<&str> = "Wed Dec  2 10:11:12 2026".split_whitespace().collect();
        assert_eq!(parse_lstart(&words), Some(20261202101112));
        let words: Vec<&str> = "Mon Jan 13 00:00:05 2025".split_whitespace().collect();
        assert_eq!(parse_lstart(&words), Some(20250113000005));
        assert_eq!(parse_lstart(&["Mon", "Foo", "1", "00:00:00", "2025"]), None);
        assert_eq!(parse_lstart(&["Mon", "Jan", "1", "00:00", "2025"]), None);
        assert_eq!(parse_lstart(&["Mon", "Jan", "1"]), None);
        assert!(20991231235960u64 < (1u64 << 53));
    }

    // Shaped like `LC_ALL=C ps -axww -o pid=,ppid=,ruid=,rss=,time=,state=,lstart=,comm=`
    // on macOS 14, columns right-aligned.
    const FIGURES: &str = "    0     0     0      0 104:12.34 Rs   Mon Nov 30 08:00:01 2026     kernel_task
    1     0     0  12976   3:01.22 Ss   Mon Nov 30 08:00:01 2026     /sbin/launchd
  612     1   501 412345   9:59.01 S    Tue Dec  1 09:15:42 2026     /Applications/Google Chrome.app/Contents/MacOS/Google Chrome
  640   612   501  98304   0:12.50 S    Tue Dec  1 09:15:43 2026     /Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/131.0/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)
  701   700   501   5120   0:00.20 Ss+  Wed Dec  2 10:11:12 2026     -zsh
  702   701   501      0   0:00.00 Z+   Wed Dec  2 10:11:13 2026     (node)
";
    const ARGS: &str = "    0 kernel_task
    1 /sbin/launchd
  612 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome --restore-last-session
  640 /Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Versions/131.0/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer) --type=renderer
  701 -zsh
";

    #[test]
    fn a_scan_joins_figures_and_command_lines() {
        let procs = parse_scan(FIGURES, ARGS);
        assert_eq!(procs.iter().map(|p| p.pid).collect::<Vec<_>>(), [1, 612, 640, 701, 702]);

        let chrome = &procs[1];
        assert_eq!(chrome.ppid, 1);
        assert_eq!(chrome.uid, Some(501));
        assert_eq!(chrome.rss_kb, 412345);
        assert_eq!(chrome.ticks, (9 * 60 + 59) * 100 + 1);
        assert_eq!(chrome.state, 'S');
        assert_eq!(chrome.start_time, 20261201091542);
        assert_eq!(chrome.comm, "Google Chrome");
        assert_eq!(chrome.exe_name, "Google Chrome");
        assert_eq!(chrome.cmdline, "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --restore-last-session");
        assert!(chrome.is_live_userspace());

        assert_eq!(procs[2].comm, "Google Chrome Helper (Renderer)");
        assert!(procs[2].cmdline.ends_with("--type=renderer"));

        let zsh = &procs[3];
        assert_eq!((zsh.comm.as_str(), zsh.state, zsh.cmdline.as_str()), ("-zsh", 'S', "-zsh"));

        // A zombie has no args line; it keeps its name and is not live.
        let zombie = &procs[4];
        assert_eq!(zombie.state, 'Z');
        assert_eq!(zombie.cmdline, "(node)");
        assert!(!zombie.is_live_userspace());
    }

    #[test]
    fn short_or_garbled_ps_lines_are_skipped() {
        assert!(parse_ps_line("  612     1   501").is_none());
        assert!(parse_ps_line("x 1 501 0 0:00.00 S Wed Dec 2 10:11:12 2026 foo").is_none());
        assert!(parse_ps_line("612 1 501 0 0:00.00 S Wed Dec 2 10:11:12 2026").is_none());
        assert!(parse_ps_line("").is_none());
        assert!(parse_args("   \n").is_empty());
    }

    // `vm_stat` on an Apple Silicon Mac with 16 GiB.
    const VM_STAT: &str = "Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                                5000.
Pages active:                            300000.
Pages inactive:                          290000.
Pages speculative:                         4000.
Pages throttled:                              0.
Pages wired down:                        150000.
Pages purgeable:                          10000.
\"Translation faults\":                1234567890.
Pages copy-on-write:                   12345678.
Pages zero filled:                    987654321.
Pages reactivated:                      1234567.
Pages purged:                            123456.
File-backed pages:                       250000.
Anonymous pages:                         344000.
Pages stored in compressor:              400000.
Pages occupied by compressor:            100000.
Decompressions:                         1234567.
Compressions:                           2345678.
Pageins:                                3456789.
Pageouts:                                 12345.
Swapins:                                      0.
Swapouts:                                     0.
";

    #[test]
    fn vm_stat_counts_used_like_activity_monitor() {
        let (page, c) = parse_vm_stat(VM_STAT);
        assert_eq!(page, Some(16384));
        assert_eq!(c["Pages wired down"], 150000);
        assert_eq!(c["Translation faults"], 1234567890);

        let total = 16u64 << 30; // 1 048 576 pages of 16 KiB
        // used = (344000 - 10000) + 150000 + 100000 = 584000 pages
        let avail = available_kb(total, VM_STAT, None);
        assert_eq!(avail, (1_048_576 - 584_000) * 16);
        let info = MemInfoKb { total: total / 1024, available: avail, swap_total: 0, swap_free: 0 }.summary();
        assert_eq!(info.used_pct, 55); // 584000 / 1048576

        // Without "Anonymous pages": free + inactive + speculative + purgeable.
        let old = "Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free: 100.\nPages inactive: 200.\nPages speculative: 30.\nPages purgeable: 70.\n";
        assert_eq!(available_kb(1 << 30, old, None), 400 * 4);
        // No header: the sysctl page size is used; no page size at all reads as 0.
        assert_eq!(available_kb(1 << 30, "Pages free: 10.\n", Some(4096)), 40);
        assert_eq!(available_kb(1 << 30, "Pages free: 10.\n", None), 0);
    }

    #[test]
    fn swapusage_in_kb() {
        assert_eq!(
            parse_swapusage("total = 2048.00M  used = 1024.50M  free = 1023.50M  (encrypted)"),
            (2048 * 1024, 1_048_064)
        );
        assert_eq!(parse_swapusage("total = 0.00M  used = 0.00M  free = 0.00M  (encrypted)"), (0, 0));
        assert_eq!(parse_swapusage("total = 1.00G  used = 0.50G  free = 0.50G"), (1 << 20, 1 << 19));
        assert_eq!(parse_swapusage(""), (0, 0));
    }

    #[test]
    fn applescript_strings_are_escaped() {
        assert_eq!(applescript_string("DevsPro closed \"VS Code\""), r#""DevsPro closed \"VS Code\"""#);
        assert_eq!(applescript_string("a\\b\nc"), r#""a\\b c""#);
    }

    #[test]
    fn launchd_state_line() {
        let out = "system/org.nginx = {\n\tactive count = 1\n\tpath = /Library/LaunchDaemons/org.nginx.plist\n\tstate = running\n\n\tprogram = /opt/homebrew/bin/nginx\n}\n";
        assert!(launchd_running(out));
        assert!(!launchd_running(&out.replace("state = running", "state = not running")));
        assert!(!launchd_running("Could not find service \"x\" in domain for system"));
    }
}
