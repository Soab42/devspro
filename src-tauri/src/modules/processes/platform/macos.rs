//! macOS. Listening ports come from `lsof -iTCP -sTCP:LISTEN`, read in its
//! machine-readable `-F` form rather than the column layout, and command lines from
//! one `ps` for all the pids found. Without elevation lsof only sees the user's own
//! processes' sockets — the same limit `ss -p` has on Linux for the pid column — so
//! a root daemon's port is listed by nobody here; that is said on the page rather
//! than guessed at.

use std::collections::HashMap;
use std::process::Command;

use super::super::PortEntry;

pub fn list_listening_ports() -> Result<Vec<PortEntry>, String> {
    // +c 0: the full command name, not lsof's default first nine characters.
    // -n -P: numeric addresses and ports, no DNS or /etc/services lookups.
    let output = Command::new("/usr/sbin/lsof")
        .args(["+c", "0", "-n", "-P", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])
        .output()
        .map_err(|e| format!("failed to run lsof: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    // lsof exits 1 when it found nothing to list, which is not an error here.
    if !output.status.success() && !text.trim().is_empty() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let mut entries = parse_lsof(&text);
    let pids: Vec<u32> = entries.iter().filter_map(|e| e.pid).collect();
    let commands = command_lines(&pids);
    for entry in &mut entries {
        entry.command = entry.pid.and_then(|pid| commands.get(&pid).cloned());
    }
    Ok(entries)
}

/// `-F pcn` prints one field per line, tagged by its first character: `p<pid>` and
/// `c<command>` open a process, then each of its files has `f<fd>` and `n<name>`,
/// the name being `addr:port` (`*:80`, `127.0.0.1:5432`, `[::1]:631`).
///
/// A socket shared by several processes — nginx's workers inherit the master's — is
/// listed once, under the first (lowest) pid, which is how `ss` shows it too.
fn parse_lsof(text: &str) -> Vec<PortEntry> {
    let mut entries: Vec<PortEntry> = Vec::new();
    let mut pid: Option<u32> = None;
    let mut name: Option<String> = None;
    for line in text.lines() {
        let (tag, value) = match line.chars().next() {
            Some(c) => (c, &line[c.len_utf8()..]),
            None => continue,
        };
        match tag {
            'p' => {
                pid = value.parse().ok();
                name = None;
            }
            'c' => name = Some(value.to_string()),
            'n' => {
                // A connected socket would read `a:1->b:2`; LISTEN never does, but skip it.
                if value.contains("->") {
                    continue;
                }
                let Some((addr, port)) = value.rsplit_once(':') else { continue };
                let Ok(port) = port.parse::<u16>() else { continue };
                let address = addr.trim_start_matches('[').trim_end_matches(']').to_string();
                if entries.iter().any(|e| e.port == port && e.address == address) {
                    continue;
                }
                entries.push(PortEntry {
                    port,
                    address,
                    pid,
                    process_name: name.clone(),
                    command: None,
                });
            }
            _ => {}
        }
    }
    entries.sort_by(|a, b| a.port.cmp(&b.port).then(a.address.cmp(&b.address)));
    entries
}

/// `ps -ww -o pid=,args=`: one line per pid, the pid then the whole command line.
fn command_lines(pids: &[u32]) -> HashMap<u32, String> {
    if pids.is_empty() {
        return HashMap::new();
    }
    let list = pids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let Ok(output) = Command::new("/bin/ps").args(["-ww", "-o", "pid=,args=", "-p", &list]).output() else {
        return HashMap::new();
    };
    parse_ps_args(&String::from_utf8_lossy(&output.stdout))
}

fn parse_ps_args(text: &str) -> HashMap<u32, String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let (pid, args) = line.split_once(char::is_whitespace)?;
            Some((pid.parse().ok()?, args.trim().to_string()))
        })
        .filter(|(_, args): &(u32, String)| !args.is_empty())
        .collect()
}

/// `ps -o comm=` prints the full executable path on macOS, unlike on Linux.
pub fn exe_path(pid: u32) -> Option<String> {
    let output = Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && path.starts_with('/')).then_some(path)
}

pub fn process_name(pid: u32) -> Option<String> {
    let path = exe_path(pid)?;
    Some(path.rsplit('/').next().unwrap_or(&path).to_string())
}

pub fn kill(pid: u32, force: bool) -> Result<String, String> {
    super::unix_kill(pid, force)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsof_field_output_becomes_one_entry_per_listening_address() {
        let text = "p412\ncnginx\nf6\nn*:80\nf7\nn*:443\np413\ncnginx\nf6\nn*:80\n\
                    p900\ncpostgres\nf7\nn[::1]:5432\nf8\nn127.0.0.1:5432\np950\ncrapportd\nf3\nn10.0.0.2:5000->10.0.0.9:1\n";
        let e = parse_lsof(text);
        let summary: Vec<(u16, &str, Option<u32>, Option<&str>)> = e
            .iter()
            .map(|e| (e.port, e.address.as_str(), e.pid, e.process_name.as_deref()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (80, "*", Some(412), Some("nginx")),
                (443, "*", Some(412), Some("nginx")),
                (5432, "127.0.0.1", Some(900), Some("postgres")),
                (5432, "::1", Some(900), Some("postgres")),
            ]
        );
    }

    #[test]
    fn empty_lsof_output_is_an_empty_list() {
        assert!(parse_lsof("").is_empty());
    }

    #[test]
    fn ps_args_keep_spaces_inside_the_command_line() {
        let m = parse_ps_args("  412 nginx: master process /opt/homebrew/opt/nginx/bin/nginx -g daemon off;\n  900 /opt/homebrew/bin/postgres -D /opt/homebrew/var/postgresql@17\n");
        assert_eq!(m.get(&412).map(String::as_str), Some("nginx: master process /opt/homebrew/opt/nginx/bin/nginx -g daemon off;"));
        assert_eq!(m.get(&900).map(String::as_str), Some("/opt/homebrew/bin/postgres -D /opt/homebrew/var/postgresql@17"));
    }
}
