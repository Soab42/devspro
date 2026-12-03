//! `devspro --mcp-guard --client <id>`: the Claude Code PreToolUse hook that
//! "Enforce DevsPro first" installs (see `enforce`). Claude Code sends the
//! tool call as JSON on stdin; when a shell command, file read or local fetch
//! does something a DevsPro tool covers, the guard exits 2 with a line naming
//! that tool, which Claude Code shows the model instead of running the call.
//!
//! It never starts Tauri, a runtime or DevsPro, and it fails open: anything it
//! can't read or doesn't recognise is allowed (exit 0). It also allows when
//! MCP is off or paused, the client is unknown, revoked or no longer enforced,
//! or the user didn't give this client the matching tool (scope, disabled
//! module, tier — the same `policy` the tools use). A command carrying the
//! comment `# devspro: <reason>` is the agent's way past it, once DevsPro had
//! no matching action or failed.

use super::clients::ToolMode;
use super::policy::Scope;
use super::registry::{self, Tool};
use super::{bridge, clients, grouped, paths, policy, settings};
use serde_json::Value;
use std::io::Read;

/// The guard runs instead of the app when this is among the arguments.
pub const GUARD_FLAG: &str = "--mcp-guard";

/// What lets a command through.
pub const ESCAPE: &str = "# devspro:";

/// The tool DevsPro has for what a command does.
#[derive(Debug, PartialEq)]
pub struct Rule {
    /// The real tool's name; grouped clients are told its group and action.
    pub tool: &'static str,
    /// "DevsPro manages {what} here."
    pub what: &'static str,
}

const PORTS: Rule = Rule { tool: "ports_list", what: "listening ports and the processes holding them" };
const PROCESSES: Rule = Rule { tool: "memory_snapshot", what: "running processes and their memory use" };
const KILL: Rule = Rule { tool: "process_kill", what: "ending processes" };
const SYSTEM: Rule = Rule { tool: "system_info", what: "this machine's system info" };
const HOSTS: Rule = Rule { tool: "hosts_read", what: "the hosts file" };
const WEB_SERVER: Rule = Rule { tool: "webserver_status", what: "the web server (nginx/Apache)" };
const CERTS: Rule = Rule { tool: "ssl_ca_status", what: "the local HTTPS certificate authority" };
const DOCKER: Rule = Rule { tool: "docker_list_containers", what: "Docker" };
const REDIS: Rule = Rule { tool: "redis_ping", what: "Redis" };
const DATABASES: Rule = Rule { tool: "db_query", what: "database servers and queries" };
const DUMPS: Rule = Rule { tool: "db_dump", what: "database dumps" };
const HTTP: Rule = Rule { tool: "http_fetch", what: "HTTP requests" };
const SSH: Rule = Rule { tool: "ssh_keys_list", what: "SSH keys and hosts" };
const SFTP: Rule = Rule { tool: "sftp_connect", what: "remote files over SFTP" };
const NVM: Rule = Rule { tool: "apps_nvm_versions", what: "Node versions (nvm) and installed tools" };
const SCHEDULED: Rule = Rule { tool: "scheduled_list", what: "scheduled tasks" };
const FOLDERS: Rule = Rule { tool: "cleaner_folder_sizes", what: "folder sizes and disk cleanup" };

#[cfg(test)]
const ALL_RULES: [&Rule; 17] = [
    &PORTS, &PROCESSES, &KILL, &SYSTEM, &HOSTS, &WEB_SERVER, &CERTS, &DOCKER, &REDIS, &DATABASES, &DUMPS, &HTTP,
    &SSH, &SFTP, &NVM, &SCHEDULED, &FOLDERS,
];

/// The rule for a program run as a command, given the rest of its words.
fn program_rule(program: &str, rest: &[String]) -> Option<&'static Rule> {
    Some(match program {
        "docker" | "docker-compose" => &DOCKER,
        "redis-cli" => &REDIS,
        "psql" | "mysql" | "mariadb" | "mongosh" | "mongo" | "sqlcmd" => &DATABASES,
        "pg_dump" | "pg_dumpall" | "mysqldump" | "mariadb-dump" => &DUMPS,
        "nginx" | "httpd" | "apachectl" => &WEB_SERVER,
        "mkcert" => &CERTS,
        // Windows' certutil also hashes files; only its store commands count.
        "certutil" if rest.iter().any(|w| w.contains("store")) => &CERTS,
        "netstat" | "lsof" | "ss" | "get-nettcpconnection" => &PORTS,
        "tasklist" | "get-process" | "gps" | "ps" | "top" | "htop" => &PROCESSES,
        "taskkill" | "stop-process" | "spps" | "kill" | "pkill" | "killall" => &KILL,
        "systeminfo" | "get-ciminstance" | "gcim" | "get-wmiobject" | "gwmi" | "get-computerinfo" | "wmic" | "lscpu"
        | "free" | "uname" => &SYSTEM,
        "curl" | "wget" | "invoke-webrequest" | "iwr" | "invoke-restmethod" | "irm" => &HTTP,
        "ssh-keygen" => &SSH,
        "sftp" | "scp" => &SFTP,
        "nvm" => &NVM,
        "crontab" | "schtasks" | "get-scheduledtask" => &SCHEDULED,
        "du" | "ncdu" | "dust" => &FOLDERS,
        _ => return None,
    })
}

/// Words that run the command after them (`sudo docker ps`, `cmd /c netstat`).
const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "time", "nohup", "exec", "command", "builtin", "nice", "wsl", "call", "start", "cmd",
    "powershell", "pwsh", "bash", "sh",
];

/// `C:\Tools\docker.exe` → `docker`.
fn program_name(word: &str) -> &str {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    base.strip_suffix(".exe").unwrap_or(base)
}

/// The lines a shell runs, without heredoc and here-string bodies (a commit
/// message is text, not commands).
fn command_lines(text: &str) -> String {
    let mut out = String::new();
    let mut until: Option<String> = None;
    for line in text.lines() {
        if let Some(end) = &until {
            if line.trim() == end || (end.len() == 2 && line.trim_start().starts_with(end.as_str())) {
                until = None;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
        let trimmed = line.trim_end();
        if let Some(at) = line.find("<<") {
            let word: String = line[at + 2..]
                .trim_start_matches(['-', '~'])
                .trim_start()
                .chars()
                .take_while(|c| !c.is_whitespace() && !";|&)".contains(*c))
                .filter(|c| !"'\"".contains(*c))
                .collect();
            if !word.is_empty() {
                until = Some(word);
            }
        } else if trimmed.ends_with("@'") || trimmed.ends_with("@\"") {
            let quote = trimmed.chars().last().unwrap_or('\'');
            until = Some(format!("{quote}@"));
        }
    }
    out
}

/// Each command's words: the text split at pipes, `;`, `&`, brackets, quotes
/// and newlines, so `powershell -c "Get-Process"` and `$(docker ps)` count.
fn commands(text: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = vec![Vec::new()];
    let mut word = String::new();
    for c in text.chars() {
        let separator = "|;&(){}\"'`\n\r".contains(c);
        if separator || c.is_whitespace() {
            if !word.is_empty() {
                out.last_mut().unwrap().push(std::mem::take(&mut word));
            }
            if separator && !out.last().unwrap().is_empty() {
                out.push(Vec::new());
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.last_mut().unwrap().push(word);
    }
    out.retain(|words| !words.is_empty());
    out
}

/// What a shell command does that DevsPro covers, if anything.
pub fn shell_rule(command: &str) -> Option<&'static Rule> {
    let lower = command_lines(&command.to_lowercase());
    if let Some(rule) = path_rule(&lower) {
        return Some(rule);
    }
    let slashed = lower.replace('\\', "/");
    if slashed.contains("cert:/") {
        return Some(&CERTS);
    }
    if lower.contains("measure-object") && lower.contains("-recurse") && lower.contains("-sum") {
        return Some(&FOLDERS);
    }
    for words in commands(&lower) {
        let mut rest = words.as_slice();
        while let Some((first, tail)) = rest.split_first() {
            let name = program_name(first);
            // `FOO=1 cmd`, `$x = Get-Process`, flags after a wrapper.
            if first.starts_with('$') || first.contains('=') || first.starts_with('-') {
                rest = tail;
                continue;
            }
            if WRAPPERS.contains(&name) {
                rest = tail;
                // `cmd /c …`: its switches too.
                while rest.first().is_some_and(|w| w.len() <= 3 && w.starts_with('/')) {
                    rest = &rest[1..];
                }
                continue;
            }
            if let Some(rule) = program_rule(name, tail) {
                return Some(rule);
            }
            break;
        }
    }
    None
}

/// Whether `text` names `needle` as a whole path part (not `hosts.allow`).
fn has_path(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(at, _)| {
        text[at + needle.len()..].chars().next().is_none_or(|c| !(c.is_alphanumeric() || "._-".contains(c)))
    })
}

/// Files DevsPro manages, named in a path or a command.
fn path_rule(text: &str) -> Option<&'static Rule> {
    let slashed = text.to_lowercase().replace('\\', "/");
    if has_path(&slashed, "/etc/hosts") {
        Some(&HOSTS)
    } else if has_path(&slashed, "/.ssh") {
        Some(&SSH)
    } else {
        None
    }
}

/// A URL on this machine or a local dev domain.
fn is_local_url(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("").to_lowercase();
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".test")
        || host.starts_with("127.")
        || host == "0.0.0.0"
        || host == "::1"
}

/// The rule a Claude Code tool call hits, and whether it was a shell command
/// (which can carry the escape comment).
fn call_rule(tool_name: &str, input: &Value) -> Option<(&'static Rule, bool)> {
    let field = |key: &str| input.get(key).and_then(Value::as_str);
    match tool_name {
        "Bash" | "PowerShell" => {
            let command = field("command")?;
            if command.contains(ESCAPE) {
                return None;
            }
            shell_rule(command).map(|r| (r, true))
        }
        "Read" | "Grep" | "Glob" => {
            // Grep's pattern is what it searches for, not where; Glob's is a path.
            let pattern = if tool_name == "Glob" { field("pattern") } else { None };
            let path = [field("file_path"), field("path"), pattern].into_iter().flatten().collect::<Vec<_>>();
            path_rule(&path.join(" ")).map(|r| (r, false))
        }
        // Only the local environment: reading the web stays WebFetch's job.
        "WebFetch" => field("url").filter(|u| is_local_url(u)).map(|_| (&HTTP, false)),
        _ => None,
    }
}

/// How the client should call `tool`.
fn tool_reference(tool: &Tool, mode: ToolMode) -> String {
    let prefix = format!("mcp__{}__", super::connect::SERVER_NAME);
    if mode == ToolMode::Grouped {
        if let Some(group) = grouped::group_of(tool) {
            let action = group.actions().into_iter().find(|a| a.tool.name == tool.name).map(|a| a.name);
            if let Some(action) = action {
                return format!(
                    "{prefix}{} (action {action}; {{\"action\":\"help\"}} lists actions)",
                    group.name
                );
            }
        }
    }
    format!("{prefix}{}", tool.name)
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Allow,
    /// Blocked, with what the model is told.
    Block(String),
}

/// The decision for one hook input. `scope` is read only when a rule
/// matched; None (MCP off or paused, no such client, anything unreadable)
/// allows.
pub fn check(input: &str, scope: impl FnOnce() -> Option<Scope>) -> Verdict {
    let Ok(call) = serde_json::from_str::<Value>(input) else { return Verdict::Allow };
    let Some(tool_name) = call.get("tool_name").and_then(Value::as_str) else { return Verdict::Allow };
    let null = Value::Null;
    let Some((rule, shell)) = call_rule(tool_name, call.get("tool_input").unwrap_or(&null)) else {
        return Verdict::Allow;
    };
    let Some(scope) = scope() else { return Verdict::Allow };
    if !scope.settings.enabled || !scope.client.active() || !scope.client.enforce {
        return Verdict::Allow;
    }
    let Some(tool) = registry::find(rule.tool) else { return Verdict::Allow };
    if !scope.tool_visible(&tool) {
        return Verdict::Allow;
    }
    let fallback = if shell {
        "re-run this command with the comment \"# devspro: <reason>\" appended"
    } else {
        "use the shell with the comment \"# devspro: <reason>\" appended"
    };
    Verdict::Block(format!(
        "DevsPro manages {} here. Use {}. If it has no matching action or fails, {fallback}.",
        rule.what,
        tool_reference(&tool, scope.client.tool_mode)
    ))
}

/// This client's scope from DevsPro's files, read-only. None when MCP is
/// off or paused, or anything can't be read.
fn load_scope(client_id: &str) -> Option<Scope> {
    let app_data = paths::app_data_dir().ok()?;
    let settings = settings::load(&app_data);
    if !settings.enabled || paths::paused_marker(&app_data).exists() {
        return None;
    }
    let conn = bridge::open_database(&app_data).ok()?;
    let client = clients::get(&conn, client_id).ok()??;
    let disabled_modules =
        policy::parse_disabled_modules(crate::modules::settings::get(&conn, "disabled_modules").as_deref());
    Some(Scope { settings, client, disabled_modules })
}

/// Runs the hook once; returns the exit code (2 blocks the call).
pub fn run() -> i32 {
    let mut input = String::new();
    if std::io::stdin().take(4 << 20).read_to_string(&mut input).is_err() {
        return 0;
    }
    let client_id = bridge::client_arg(&std::env::args().collect::<Vec<_>>());
    let verdict = std::panic::catch_unwind(|| check(&input, || load_scope(client_id.as_deref()?)));
    match verdict {
        Ok(Verdict::Block(message)) => {
            eprintln!("{message}");
            2
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::mcp::grouped::tests::scope;
    use crate::modules::mcp::registry::Tier;
    use serde_json::json;

    fn enforced(mode: ToolMode) -> Scope {
        let mut s = scope(mode, None, Tier::DEFAULT_GRANT.to_vec());
        s.client.enforce = true;
        s
    }

    fn hook(tool: &str, input: Value) -> String {
        json!({ "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input }).to_string()
    }

    fn bash(command: &str) -> Verdict {
        check(&hook("Bash", json!({ "command": command })), || Some(enforced(ToolMode::Grouped)))
    }

    fn blocked_by(command: &str) -> Option<&'static str> {
        shell_rule(command).map(|r| r.tool)
    }

    #[test]
    fn every_rule_names_a_real_tool() {
        for rule in ALL_RULES {
            assert!(registry::find(rule.tool).is_some(), "{} is no tool", rule.tool);
        }
    }

    #[test]
    fn the_commands_from_the_measurements_are_matched() {
        assert_eq!(blocked_by("Get-NetTCPConnection -State Listen | Sort-Object LocalPort"), Some("ports_list"));
        assert_eq!(blocked_by("netstat -ano | findstr :3000"), Some("ports_list"));
        assert_eq!(blocked_by("lsof -i :3000"), Some("ports_list"));
        assert_eq!(blocked_by("ss -tlnp"), Some("ports_list"));
        assert_eq!(blocked_by("Get-Process | Sort-Object WS -Descending | Select -First 10"), Some("memory_snapshot"));
        assert_eq!(blocked_by("ps aux --sort=-%mem | head"), Some("memory_snapshot"));
        assert_eq!(blocked_by("taskkill /PID 1234 /F"), Some("process_kill"));
        assert_eq!(blocked_by("Get-CimInstance Win32_OperatingSystem"), Some("system_info"));
        assert_eq!(blocked_by("systeminfo"), Some("system_info"));
        assert_eq!(blocked_by("Get-Content C:\\Windows\\System32\\drivers\\etc\\hosts"), Some("hosts_read"));
        assert_eq!(blocked_by("cat /etc/hosts"), Some("hosts_read"));
        assert_eq!(blocked_by("curl -s http://localhost:8080/health"), Some("http_fetch"));
        assert_eq!(blocked_by("Invoke-WebRequest https://example.com"), Some("http_fetch"));
        assert_eq!(blocked_by("ls ~/.ssh"), Some("ssh_keys_list"));
        assert_eq!(blocked_by("Get-ChildItem $env:USERPROFILE\\.ssh"), Some("ssh_keys_list"));
        assert_eq!(blocked_by("ssh-keygen -l -f key.pub"), Some("ssh_keys_list"));
        assert_eq!(blocked_by("nvm list"), Some("apps_nvm_versions"));
        assert_eq!(
            blocked_by("Get-ChildItem ~/Downloads -Recurse | Measure-Object -Property Length -Sum"),
            Some("cleaner_folder_sizes")
        );
        assert_eq!(blocked_by("du -sh ~/Downloads/*"), Some("cleaner_folder_sizes"));
        assert_eq!(blocked_by("Get-ChildItem Cert:\\CurrentUser\\Root"), Some("ssl_ca_status"));
        assert_eq!(blocked_by("certutil -store Root"), Some("ssl_ca_status"));
        assert_eq!(blocked_by("Test-NetConnection 127.0.0.1 -Port 6379; redis-cli ping"), Some("redis_ping"));
        assert_eq!(blocked_by("docker ps -a"), Some("docker_list_containers"));
        assert_eq!(blocked_by("psql -U postgres -c 'select 1'"), Some("db_query"));
        assert_eq!(blocked_by("mysqldump app > app.sql"), Some("db_dump"));
        assert_eq!(blocked_by("nginx -t"), Some("webserver_status"));
        assert_eq!(blocked_by("scp file host:/tmp"), Some("sftp_connect"));
        assert_eq!(blocked_by("schtasks /query"), Some("scheduled_list"));
    }

    #[test]
    fn commands_are_found_wherever_a_shell_would_run_them() {
        assert_eq!(blocked_by("cd app && docker compose up -d"), Some("docker_list_containers"));
        assert_eq!(blocked_by("sudo -n lsof -i :80"), Some("ports_list"));
        assert_eq!(blocked_by("cmd /c netstat -ano"), Some("ports_list"));
        assert_eq!(blocked_by("powershell -NoProfile -Command \"Get-Process node\""), Some("memory_snapshot"));
        assert_eq!(blocked_by("echo $(docker ps -q)"), Some("docker_list_containers"));
        assert_eq!(blocked_by("FOO=1 curl.exe http://x.test"), Some("http_fetch"));
        assert_eq!(blocked_by("$p = Get-NetTCPConnection -LocalPort 3000"), Some("ports_list"));
        assert_eq!(blocked_by("& docker ps"), Some("docker_list_containers"));
    }

    #[test]
    fn everything_else_is_left_alone() {
        for command in [
            "npm run dev",
            "git status",
            "cat docker-compose.yml",
            "git commit -m \"Explain how curl and docker are used\"",
            "git commit -m \"$(cat <<'EOF'\ndocker ps is no longer needed\nkill the old worker\nEOF\n)\"",
            "$msg = @'\nkill it\n'@\nWrite-Output $msg",
            "cat /etc/hostname",
            "cat /etc/hosts.allow",
            "npx prettier --check src",
            "certutil -hashfile setup.exe SHA256",
            "Get-ChildItem src -Recurse -Filter *.ts",
            "cargo test --lib",
            "node scripts/docker.js",
            "grep -r psql docs",
        ] {
            assert_eq!(shell_rule(command), None, "{command}");
        }
    }

    #[test]
    fn reads_and_fetches_are_matched_by_path_and_host() {
        let scope = || Some(enforced(ToolMode::Grouped));
        let read = |path: &str| check(&hook("Read", json!({ "file_path": path })), scope);
        assert!(matches!(read("C:\\Windows\\System32\\drivers\\etc\\hosts"), Verdict::Block(_)));
        assert!(matches!(read("C:/Users/me/.ssh/config"), Verdict::Block(_)));
        assert_eq!(read("D:\\app\\docker-compose.yml"), Verdict::Allow);
        assert_eq!(read("D:\\app\\src\\hosts.ts"), Verdict::Allow);
        let fetch = |url: &str| check(&hook("WebFetch", json!({ "url": url, "prompt": "x" })), scope);
        assert!(matches!(fetch("http://localhost:3000/api"), Verdict::Block(_)));
        assert!(matches!(fetch("https://shop.test/"), Verdict::Block(_)));
        assert!(matches!(fetch("http://[::1]:8000/"), Verdict::Block(_)));
        assert_eq!(fetch("https://docs.rs/serde"), Verdict::Allow);
        assert_eq!(fetch("https://localhost.example.com/"), Verdict::Allow);
        let grep = check(&hook("Grep", json!({ "pattern": "Host", "path": "~/.ssh" })), scope);
        assert!(matches!(grep, Verdict::Block(m) if m.contains("use the shell")));
        // Searching code for the text is not reading the file.
        let search = check(&hook("Grep", json!({ "pattern": "/etc/hosts", "path": "src" })), scope);
        assert_eq!(search, Verdict::Allow);
    }

    #[test]
    fn the_message_names_the_group_and_action_or_the_full_tool() {
        let Verdict::Block(grouped) = bash("netstat -ano") else { panic!() };
        assert_eq!(
            grouped,
            "DevsPro manages listening ports and the processes holding them here. Use mcp__devspro__system \
             (action ports_list; {\"action\":\"help\"} lists actions). If it has no matching action or fails, \
             re-run this command with the comment \"# devspro: <reason>\" appended."
        );
        let full = check(&hook("Bash", json!({ "command": "netstat -ano" })), || Some(enforced(ToolMode::Full)));
        assert!(matches!(full, Verdict::Block(m) if m.contains("Use mcp__devspro__ports_list.")));
    }

    #[test]
    fn it_allows_whenever_devspro_cant_or_shouldnt_answer() {
        let input = hook("Bash", json!({ "command": "docker ps" }));
        // The escape comment.
        assert_eq!(bash("docker ps # devspro: the docker group has no exec action"), Verdict::Allow);
        // Unreadable input, other tools, no rule.
        assert_eq!(check("not json", || Some(enforced(ToolMode::Grouped))), Verdict::Allow);
        assert_eq!(check(&hook("Edit", json!({ "file_path": "/etc/hosts" })), || Some(enforced(ToolMode::Grouped))), Verdict::Allow);
        assert_eq!(check(&hook("Bash", json!({})), || Some(enforced(ToolMode::Grouped))), Verdict::Allow);
        // No scope: MCP off or paused, unknown client, unreadable database.
        assert_eq!(check(&input, || None), Verdict::Allow);
        // MCP switched off.
        let mut off = enforced(ToolMode::Grouped);
        off.settings.enabled = false;
        assert_eq!(check(&input, || Some(off)), Verdict::Allow);
        // Revoked, or enforcement turned off.
        let mut revoked = enforced(ToolMode::Grouped);
        revoked.client.revoked_at = Some("now".into());
        assert_eq!(check(&input, || Some(revoked)), Verdict::Allow);
        let mut not_enforced = enforced(ToolMode::Grouped);
        not_enforced.client.enforce = false;
        assert_eq!(check(&input, || Some(not_enforced)), Verdict::Allow);
        // Module out of scope or switched off in DevsPro.
        let mut scoped = enforced(ToolMode::Grouped);
        scoped.client.modules = Some(vec!["workers".into()]);
        assert_eq!(check(&input, || Some(scoped)), Verdict::Allow);
        let mut disabled = enforced(ToolMode::Grouped);
        disabled.disabled_modules = vec!["docker".into()];
        assert_eq!(check(&input, || Some(disabled)), Verdict::Allow);
        // A tier the client wasn't given (killing needs "destructive").
        let mut read_only = enforced(ToolMode::Grouped);
        read_only.client.tiers = vec![Tier::Read];
        assert_eq!(check(&hook("Bash", json!({ "command": "kill 1234" })), || Some(read_only)), Verdict::Allow);
        // And the scope is only read when a rule matched.
        assert_eq!(check(&hook("Bash", json!({ "command": "git status" })), || panic!("read the scope")), Verdict::Allow);
    }
}
