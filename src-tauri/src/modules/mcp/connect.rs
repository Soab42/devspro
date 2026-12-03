//! Registering DevsPro's MCP server with an AI agent ("Connect").
//!
//! Every agent runs the same command: this executable with
//! `--mcp-stdio --client <id>`. How it is registered follows each vendor's
//! documentation (checked 2026-11-21):
//! - Claude Code, Codex CLI, Gemini CLI have an `mcp add` command, which is
//!   used: the agent edits its own config, so DevsPro never guesses its format
//!   or location. An existing `devspro` entry is removed first.
//! - Cursor and Claude Desktop have only a JSON file with `mcpServers`. Only
//!   `mcpServers.devspro` is set; every other key is kept. A file that isn't
//!   plain JSON (comments, say) is left alone and the snippet is shown
//!   instead, and the previous file is kept next to it as `.devspro-backup`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The name the server is registered under in every agent.
pub const SERVER_NAME: &str = "devspro";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    ClaudeCode,
    Codex,
    GeminiCli,
    Cursor,
    ClaudeDesktop,
}

impl Agent {
    pub const ALL: [Agent; 5] = [Agent::ClaudeCode, Agent::Codex, Agent::GeminiCli, Agent::Cursor, Agent::ClaudeDesktop];

    pub fn label(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex CLI",
            Agent::GeminiCli => "Gemini CLI",
            Agent::Cursor => "Cursor",
            Agent::ClaudeDesktop => "Claude Desktop",
        }
    }

    /// Which agent a paired client is, from the name it was paired under (the
    /// pairing form's presets; "Claude Code (work)" counts too). None for a
    /// name of the user's own.
    pub fn from_client_name(name: &str) -> Option<Agent> {
        let slug = super::clients::slug(name);
        let is = |prefix: &str| slug == prefix || slug.starts_with(&format!("{prefix}-"));
        if is("claude-code") {
            Some(Agent::ClaudeCode)
        } else if is("claude-desktop") {
            Some(Agent::ClaudeDesktop)
        } else if is("codex") {
            Some(Agent::Codex)
        } else if is("gemini") {
            Some(Agent::GeminiCli)
        } else if is("cursor") {
            Some(Agent::Cursor)
        } else {
            None
        }
    }

    /// The CLI used to register, for agents that have one.
    fn cli(self) -> Option<&'static str> {
        match self {
            Agent::ClaudeCode => Some("claude"),
            Agent::Codex => Some("codex"),
            Agent::GeminiCli => Some("gemini"),
            Agent::Cursor | Agent::ClaudeDesktop => None,
        }
    }
}

/// The command every agent runs: (program, arguments).
pub fn server_command(client_id: &str) -> Result<(String, Vec<String>), String> {
    let exe = std::env::current_exe().map_err(|e| format!("could not find DevsPro's executable: {e}"))?;
    Ok((
        exe.to_string_lossy().into_owned(),
        vec![super::STDIO_FLAG.to_string(), "--client".to_string(), client_id.to_string()],
    ))
}

pub(super) fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// The config file of the agents DevsPro edits directly.
fn config_file(agent: Agent) -> Option<PathBuf> {
    match agent {
        Agent::Cursor => home().map(|h| h.join(".cursor").join("mcp.json")),
        Agent::ClaudeDesktop => {
            if cfg!(windows) {
                std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("Claude").join("claude_desktop_config.json"))
            } else if cfg!(target_os = "macos") {
                home().map(|h| h.join("Library/Application Support/Claude/claude_desktop_config.json"))
            } else {
                home().map(|h| h.join(".config/Claude/claude_desktop_config.json"))
            }
        }
        _ => None,
    }
}

/// The `mcpServers.devspro` entry for a JSON config.
fn json_entry(agent: Agent, program: &str, args: &[String]) -> Value {
    // Cursor documents `type` as required for stdio; the others take none.
    if agent == Agent::Cursor {
        json!({ "type": "stdio", "command": program, "args": args })
    } else {
        json!({ "command": program, "args": args })
    }
}

/// Quoted for showing in a shell command line.
fn shell_quote(arg: &str) -> String {
    if arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:\\".contains(c)) {
        arg.to_string()
    } else {
        format!("\"{}\"", arg.replace('"', "\\\""))
    }
}

/// The CLI arguments that register the server (after the CLI's own name).
fn cli_add_args(agent: Agent, program: &str, args: &[String]) -> Vec<String> {
    let mut out: Vec<String> = match agent {
        Agent::ClaudeCode => ["mcp", "add", "--transport", "stdio", "--scope", "user", SERVER_NAME, "--"].map(String::from).to_vec(),
        Agent::Codex => ["mcp", "add", SERVER_NAME, "--"].map(String::from).to_vec(),
        Agent::GeminiCli => ["mcp", "add", "-s", "user", SERVER_NAME].map(String::from).to_vec(),
        _ => return Vec::new(),
    };
    out.push(program.to_string());
    if agent == Agent::GeminiCli {
        // Gemini's own options end at `--`; the server's arguments follow.
        out.push("--".to_string());
    }
    out.extend(args.iter().cloned());
    out
}

fn cli_remove_args(agent: Agent) -> Vec<String> {
    match agent {
        Agent::ClaudeCode => ["mcp", "remove", "--scope", "user", SERVER_NAME].map(String::from).to_vec(),
        Agent::Codex => ["mcp", "remove", SERVER_NAME].map(String::from).to_vec(),
        Agent::GeminiCli => ["mcp", "remove", "-s", "user", SERVER_NAME].map(String::from).to_vec(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    pub agent: Agent,
    pub label: &'static str,
    /// "cli" (the agent's `mcp add`) or "file" (DevsPro edits its JSON config).
    pub method: &'static str,
    /// Whether Connect can do it here: the CLI is installed, or the config
    /// file's folder exists (the app has been run).
    pub available: bool,
    /// The CLI's path or the config file's.
    pub location: Option<String>,
    /// What to do by hand: a command line or a JSON block.
    pub snippet: String,
}

pub fn targets(client_id: &str) -> Result<Vec<Target>, String> {
    let (program, args) = server_command(client_id)?;
    Ok(Agent::ALL
        .iter()
        .map(|&agent| match agent.cli() {
            Some(cli) => {
                let found = crate::modules::ai::locate(cli);
                let line = std::iter::once(cli.to_string())
                    .chain(cli_add_args(agent, &program, &args).iter().map(|a| shell_quote(a)))
                    .collect::<Vec<_>>()
                    .join(" ");
                Target {
                    agent,
                    label: agent.label(),
                    method: "cli",
                    available: found.is_some(),
                    location: found.map(|p| p.to_string_lossy().into_owned()),
                    snippet: line,
                }
            }
            None => {
                let file = config_file(agent);
                let snippet = serde_json::to_string_pretty(
                    &json!({ "mcpServers": { SERVER_NAME: json_entry(agent, &program, &args) } }),
                )
                .unwrap_or_default();
                Target {
                    agent,
                    label: agent.label(),
                    method: "file",
                    available: file.as_ref().and_then(|f| f.parent()).is_some_and(Path::exists),
                    location: file.map(|f| f.to_string_lossy().into_owned()),
                    snippet,
                }
            }
        })
        .collect())
}

/// Registers the server with `agent` for `client_id`. Returns what was done.
pub fn connect(agent: Agent, client_id: &str) -> Result<String, String> {
    let (program, args) = server_command(client_id)?;
    match agent.cli() {
        Some(cli) => {
            let path = crate::modules::ai::locate(cli)
                .ok_or_else(|| format!("{} isn't installed (no `{cli}` found); install it or copy the command", agent.label()))?;
            // A previous registration (another client id, an older path) would
            // make `add` fail; whether there was one doesn't matter.
            let _ = run_cli(&path, &cli_remove_args(agent));
            run_cli(&path, &cli_add_args(agent, &program, &args))
                .map(|_| format!("Added to {} for every project. Restart its sessions to see DevsPro's tools.", agent.label()))
        }
        None => {
            let file = config_file(agent).ok_or("could not find this user's home folder")?;
            merge_json_config(&file, json_entry(agent, &program, &args))?;
            Ok(format!("Added to {}. Restart {} to see DevsPro's tools.", file.display(), agent.label()))
        }
    }
}

/// Runs an agent CLI, hidden, with a time limit. Err carries its output.
fn run_cli(path: &Path, args: &[String]) -> Result<String, String> {
    #[cfg(windows)]
    let argv = crate::modules::ai::launch_argv("", Some(path));
    #[cfg(not(windows))]
    let argv = vec![path.to_string_lossy().into_owned()];
    let mut command = std::process::Command::new(&argv[0]);
    command.args(&argv[1..]).args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run {}: {e}", path.display()))?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let output = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .map_err(|_| format!("{} didn't finish within a minute", path.display()))?
        .map_err(|e| e.to_string())?;
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text.trim().to_string())
    } else {
        Err(format!("{} failed: {}", path.display(), text.trim()))
    }
}

/// Sets `mcpServers.devspro` in a JSON config, keeping everything else. The
/// previous file is copied to `<file>.devspro-backup` first.
pub fn merge_json_config(file: &Path, entry: Value) -> Result<(), String> {
    let mut root = match std::fs::read_to_string(file) {
        Ok(text) if text.trim().is_empty() => json!({}),
        Ok(text) => serde_json::from_str::<Value>(&text).map_err(|_| {
            format!(
                "{} isn't plain JSON (it may have comments), so DevsPro left it alone; add the snippet by hand",
                file.display()
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(format!("could not read {}: {e}", file.display())),
    };
    let Some(object) = root.as_object_mut() else {
        return Err(format!("{} doesn't hold a JSON object; add the snippet by hand", file.display()));
    };
    let servers = object.entry("mcpServers").or_insert_with(|| json!({}));
    let Some(servers) = servers.as_object_mut() else {
        return Err(format!("`mcpServers` in {} isn't an object; add the snippet by hand", file.display()));
    };
    servers.insert(SERVER_NAME.to_string(), entry);

    if file.exists() {
        let mut backup = file.as_os_str().to_os_string();
        backup.push(".devspro-backup");
        std::fs::copy(file, PathBuf::from(backup)).map_err(|e| format!("could not back up {}: {e}", file.display()))?;
    } else if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    std::fs::write(file, text + "\n").map_err(|e| format!("could not write {}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("devspro-connect-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.json")
    }

    #[test]
    fn cli_lines_follow_each_vendors_docs() {
        let args = vec!["--mcp-stdio".to_string(), "--client".to_string(), "codex".to_string()];
        assert_eq!(
            cli_add_args(Agent::ClaudeCode, "C:/D/devspro.exe", &args).join(" "),
            "mcp add --transport stdio --scope user devspro -- C:/D/devspro.exe --mcp-stdio --client codex"
        );
        assert_eq!(
            cli_add_args(Agent::Codex, "/opt/devspro", &args).join(" "),
            "mcp add devspro -- /opt/devspro --mcp-stdio --client codex"
        );
        assert_eq!(
            cli_add_args(Agent::GeminiCli, "/opt/devspro", &args).join(" "),
            "mcp add -s user devspro /opt/devspro -- --mcp-stdio --client codex"
        );
        assert_eq!(shell_quote("C:\\Program Files\\DevsPro\\devspro.exe"), "\"C:\\Program Files\\DevsPro\\devspro.exe\"");
    }

    #[test]
    fn json_merge_keeps_other_servers_and_keys_and_backs_up() {
        let file = temp("merge");
        std::fs::write(&file, r#"{"theme":"dark","mcpServers":{"other":{"command":"x"},"devspro":{"command":"old"}}}"#).unwrap();
        merge_json_config(&file, json!({"command": "new", "args": ["--mcp-stdio"]})).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["theme"], "dark");
        assert_eq!(saved["mcpServers"]["other"]["command"], "x");
        assert_eq!(saved["mcpServers"]["devspro"]["command"], "new");
        let mut backup = file.as_os_str().to_os_string();
        backup.push(".devspro-backup");
        assert!(std::fs::read_to_string(PathBuf::from(backup)).unwrap().contains("old"));
    }

    #[test]
    fn json_merge_creates_a_missing_file_and_refuses_non_json() {
        let file = temp("new");
        std::fs::remove_file(&file).ok();
        merge_json_config(&file, json!({"command": "x"})).unwrap();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["mcpServers"]["devspro"]["command"], "x");

        let commented = temp("comments");
        let original = "{\n  // mine\n  \"mcpServers\": {}\n}";
        std::fs::write(&commented, original).unwrap();
        assert!(merge_json_config(&commented, json!({})).unwrap_err().contains("plain JSON"));
        assert_eq!(std::fs::read_to_string(&commented).unwrap(), original);
    }

    #[test]
    fn agents_are_recognised_from_the_pairing_name() {
        assert_eq!(Agent::from_client_name("Claude Code"), Some(Agent::ClaudeCode));
        assert_eq!(Agent::from_client_name("Claude Code (work)"), Some(Agent::ClaudeCode));
        assert_eq!(Agent::from_client_name("Claude Desktop"), Some(Agent::ClaudeDesktop));
        assert_eq!(Agent::from_client_name("Codex CLI"), Some(Agent::Codex));
        assert_eq!(Agent::from_client_name("Gemini CLI"), Some(Agent::GeminiCli));
        assert_eq!(Agent::from_client_name("Cursor"), Some(Agent::Cursor));
        assert_eq!(Agent::from_client_name("Claude"), None);
        assert_eq!(Agent::from_client_name("Codexy"), None);
    }

    #[test]
    fn cursor_entries_say_stdio_and_snippets_name_the_client() {
        assert_eq!(json_entry(Agent::Cursor, "p", &[])["type"], "stdio");
        assert!(json_entry(Agent::ClaudeDesktop, "p", &[]).get("type").is_none());
        let targets = targets("claude-code").unwrap();
        assert_eq!(targets.len(), 5);
        assert!(targets.iter().all(|t| t.snippet.contains("claude-code")));
    }
}
