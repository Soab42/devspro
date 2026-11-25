//! "Enforce DevsPro first", per paired agent and off by default: writes a
//! short rule into the agent's own instructions file and, for Claude Code, a
//! PreToolUse hook that runs `devspro --mcp-guard` (see `guard`) before shell
//! commands and file reads. Turning it off, or revoking the agent, removes
//! exactly what was added and nothing else.
//!
//! - Claude Code: a hook entry in `~/.claude/settings.json` (ours is the one
//!   whose command has `--mcp-guard --client <id>`; every other key and hook is
//!   kept) and the marked block in `~/.claude/CLAUDE.md`.
//! - Codex CLI: the block in `~/.codex/AGENTS.md`; Gemini CLI: in
//!   `~/.gemini/GEMINI.md`. Neither has a hook.
//! - Cursor and Claude Desktop keep their rules elsewhere: not supported.
//!
//! Before its first change to a file, the file is copied to
//! `<file>.devspro-backup` (an existing backup is kept: it is the file as it
//! was before DevsPro touched it). Both directions are idempotent.

use super::connect::Agent;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const BLOCK_START: &str = "<!-- devspro:enforce:start -->";
pub const BLOCK_END: &str = "<!-- devspro:enforce:end -->";

/// The Claude Code tools the guard looks at.
pub const HOOK_MATCHER: &str = "Bash|PowerShell|Read|Grep|Glob|WebFetch";

/// Where each agent keeps its user-wide config. Tests point these at a temp
/// folder; `real()` is this user's.
#[derive(Debug, Clone)]
pub struct ConfigDirs {
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub gemini: PathBuf,
}

impl ConfigDirs {
    /// This user's: `CLAUDE_CONFIG_DIR` / `CODEX_HOME` when set, as the agents
    /// themselves read them.
    pub fn real() -> Result<ConfigDirs, String> {
        let home = super::connect::home().ok_or("could not find this user's home folder")?;
        let env_or = |var: &str, default: PathBuf| {
            std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or(default)
        };
        Ok(ConfigDirs {
            claude: env_or("CLAUDE_CONFIG_DIR", home.join(".claude")),
            codex: env_or("CODEX_HOME", home.join(".codex")),
            gemini: home.join(".gemini"),
        })
    }

    /// The instructions file the rule block goes into.
    fn rules_file(&self, agent: Agent) -> Option<PathBuf> {
        match agent {
            Agent::ClaudeCode => Some(self.claude.join("CLAUDE.md")),
            Agent::Codex => Some(self.codex.join("AGENTS.md")),
            Agent::GeminiCli => Some(self.gemini.join("GEMINI.md")),
            Agent::Cursor | Agent::ClaudeDesktop => None,
        }
    }

    fn claude_settings(&self) -> PathBuf {
        self.claude.join("settings.json")
    }
}

/// Whether DevsPro can enforce itself for this agent, or why not.
pub fn support(agent: Option<Agent>) -> Result<Agent, String> {
    match agent {
        Some(agent @ (Agent::ClaudeCode | Agent::Codex | Agent::GeminiCli)) => Ok(agent),
        Some(agent) => Err(format!("{} has no user-wide instructions file DevsPro can add a rule to", agent.label())),
        None => Err("DevsPro can enforce itself only for agents paired as Claude Code, Codex CLI or Gemini CLI".into()),
    }
}

/// The rule, for the agent's own instructions file.
pub fn rule_block(agent: Agent) -> String {
    let tools = if agent == Agent::ClaudeCode {
        "the `mcp__devspro__*` tools"
    } else {
        "the `devspro` MCP server's tools"
    };
    format!(
        "{BLOCK_START}\n## DevsPro\nDevsPro manages this machine's web server, sites and hosts file, Docker, databases, \
         Redis, workers, scheduled tasks, mail catcher, LLM traces, processes, ports and memory, SSH/SFTP, HTTP \
         requests, installed tools and disk cleanup. For these, use {tools} (call a group with \
         `{{\"action\":\"help\"}}` to list its actions) instead of shell commands or editing their files. Use the \
         shell only if DevsPro has no matching action or it fails, and say so.\n{BLOCK_END}"
    )
}

/// The hook's command line: this executable, quoted, with forward slashes so
/// the same line works in the shell Claude Code runs hooks with on Windows
/// (Git Bash) as well as in cmd.
pub fn guard_command(exe: &Path, client_id: &str) -> String {
    let exe = exe.to_string_lossy();
    let exe = if cfg!(windows) { exe.replace('\\', "/") } else { exe.into_owned() };
    format!("\"{exe}\" {} --client {client_id}", super::guard::GUARD_FLAG)
}

/// Turns enforcement on or off for `client_id` as `agent`. `keep_rule`: other
/// clients of the same agent still enforce, so turning off leaves the shared
/// rule block (but removes this client's hook). Returns what was done.
pub fn apply(
    dirs: &ConfigDirs,
    agent: Agent,
    client_id: &str,
    on: bool,
    keep_rule: bool,
    exe: &Path,
) -> Result<String, String> {
    let agent = support(Some(agent))?;
    let rules = dirs.rules_file(agent).ok_or("no rules file")?;
    let mut touched: Vec<String> = Vec::new();
    if agent == Agent::ClaudeCode {
        let settings = dirs.claude_settings();
        let hook = on.then(|| guard_command(exe, client_id));
        if edit_json(&settings, |root| set_hook(root, client_id, hook.as_deref()))? {
            touched.push(settings.display().to_string());
        }
    }
    let block = (on || keep_rule).then(|| rule_block(agent));
    if edit_text(&rules, |text| set_block(text, block.as_deref()))? {
        touched.push(rules.display().to_string());
    }
    let what = if on { "Enforced" } else { "Removed" };
    Ok(if touched.is_empty() {
        format!("{what}: {} already matched.", agent.label())
    } else {
        format!("{what} in {}.", touched.join(" and "))
    })
}

fn backup_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(".devspro-backup");
    PathBuf::from(name)
}

/// Writes `text` (or deletes the file when it is empty and DevsPro created
/// it), backing the file up before DevsPro's first change to it.
fn write_file(file: &Path, text: &str) -> Result<(), String> {
    let backup = backup_path(file);
    if text.trim().is_empty() && !backup.exists() {
        // Nothing of the user's was in it before DevsPro: it goes again.
        return match std::fs::remove_file(file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("could not remove {}: {e}", file.display())),
        };
    }
    if file.exists() && !backup.exists() {
        std::fs::copy(file, &backup).map_err(|e| format!("could not back up {}: {e}", file.display()))?;
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(file, text).map_err(|e| format!("could not write {}: {e}", file.display()))
}

fn read_file(file: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("could not read {}: {e}", file.display())),
    }
}

/// Applies `change` to a text file; true when it changed anything.
fn edit_text(file: &Path, change: impl FnOnce(&str) -> String) -> Result<bool, String> {
    let before = read_file(file)?;
    let after = change(before.as_deref().unwrap_or(""));
    if after == before.as_deref().unwrap_or("") {
        return Ok(false);
    }
    write_file(file, &after)?;
    Ok(true)
}

/// Applies `change` to a JSON config; true when it changed anything. A file
/// that isn't plain JSON (comments, say) is left alone.
fn edit_json(file: &Path, change: impl FnOnce(&mut Value)) -> Result<bool, String> {
    let before = read_file(file)?;
    let mut root = match before.as_deref() {
        None => json!({}),
        Some(text) if text.trim().is_empty() => json!({}),
        Some(text) => serde_json::from_str::<Value>(text)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| format!("{} isn't a plain JSON object, so DevsPro left it alone", file.display()))?,
    };
    let original = root.clone();
    change(&mut root);
    if root == original {
        return Ok(false);
    }
    let text = if root.as_object().is_some_and(|o| o.is_empty()) {
        String::new()
    } else {
        serde_json::to_string_pretty(&root).map_err(|e| e.to_string())? + "\n"
    };
    write_file(file, &text)?;
    Ok(true)
}

/// Whether a hook command is the guard for this client.
fn is_our_hook(command: &str, client_id: &str) -> bool {
    let mut words = command.split_whitespace();
    command.contains(super::guard::GUARD_FLAG)
        && words.any(|w| w == "--client") && words.next().is_some_and(|id| id == client_id)
}

/// Removes this client's guard hook from `hooks.PreToolUse`, then adds
/// `command` when given. Groups and keys left empty by the removal go too;
/// everything else stays as it was.
fn set_hook(root: &mut Value, client_id: &str, command: Option<&str>) {
    let Some(object) = root.as_object_mut() else { return };
    if let Some(Value::Object(hooks)) = object.get_mut("hooks") {
        if let Some(Value::Array(groups)) = hooks.get_mut("PreToolUse") {
            groups.retain_mut(|group| {
                let Some(Value::Array(list)) = group.get_mut("hooks") else { return true };
                let before = list.len();
                list.retain(|h| !h["command"].as_str().is_some_and(|c| is_our_hook(c, client_id)));
                !(list.is_empty() && before > 0)
            });
            if groups.is_empty() {
                hooks.remove("PreToolUse");
            }
        }
        if hooks.is_empty() {
            object.remove("hooks");
        }
    }
    let Some(command) = command else { return };
    let hooks = object.entry("hooks").or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let groups = hooks.as_object_mut().unwrap().entry("PreToolUse").or_insert_with(|| json!([]));
    if !groups.is_array() {
        *groups = json!([]);
    }
    groups.as_array_mut().unwrap().push(json!({
        "matcher": HOOK_MATCHER,
        "hooks": [{ "type": "command", "command": command, "timeout": 10 }],
    }));
}

/// The text with DevsPro's block replaced by `block`, added (at the end) or
/// removed (None), leaving the rest exactly as it was.
fn set_block(text: &str, block: Option<&str>) -> String {
    let found = text.find(BLOCK_START).and_then(|start| {
        text[start..].find(BLOCK_END).map(|end| (start, start + end + BLOCK_END.len()))
    });
    match (found, block) {
        (Some((start, end)), Some(block)) => format!("{}{block}{}", &text[..start], &text[end..]),
        (Some((start, end)), None) => {
            fn strip_newline(s: &str) -> &str {
                s.strip_prefix("\r\n").or_else(|| s.strip_prefix('\n')).unwrap_or(s)
            }
            let mut before = &text[..start];
            // The newline after the block and the blank line next to it were ours.
            let mut after = strip_newline(&text[end..]);
            if after.is_empty() {
                if before.ends_with("\n\n") {
                    before = &before[..before.len() - 1];
                }
            } else if before.is_empty() || before.ends_with("\n\n") {
                after = strip_newline(after);
            }
            format!("{before}{after}")
        }
        (None, Some(block)) if text.is_empty() => format!("{block}\n"),
        (None, Some(block)) if text.ends_with('\n') => format!("{text}\n{block}\n"),
        (None, Some(block)) => format!("{text}\n\n{block}\n"),
        (None, None) => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(name: &str) -> ConfigDirs {
        let root = std::env::temp_dir().join(format!("devspro-enforce-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        ConfigDirs { claude: root.join(".claude"), codex: root.join(".codex"), gemini: root.join(".gemini") }
    }

    fn exe() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\Program Files\DevsPro\devspro.exe" } else { "/opt/devspro/devspro" })
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn the_rule_is_short_and_names_the_tools() {
        for agent in [Agent::ClaudeCode, Agent::Codex, Agent::GeminiCli] {
            let block = rule_block(agent);
            let words = block.lines().filter(|l| !l.starts_with("<!--")).flat_map(str::split_whitespace).count();
            assert!(words <= 90, "{words} words");
            assert!(block.starts_with(BLOCK_START) && block.ends_with(BLOCK_END));
        }
        assert!(rule_block(Agent::ClaudeCode).contains("mcp__devspro__"));
        assert!(!rule_block(Agent::Codex).contains("mcp__devspro__"));
    }

    #[test]
    fn only_three_agents_are_supported() {
        assert!(support(Some(Agent::ClaudeCode)).is_ok());
        assert!(support(Some(Agent::Codex)).is_ok());
        assert!(support(Some(Agent::GeminiCli)).is_ok());
        assert!(support(Some(Agent::Cursor)).is_err());
        assert!(support(Some(Agent::ClaudeDesktop)).is_err());
        assert!(support(None).is_err());
    }

    #[test]
    fn the_guard_command_is_quoted_and_names_the_client() {
        let command = guard_command(&exe(), "claude-code");
        assert!(command.starts_with('"'));
        assert!(command.ends_with("\" --mcp-guard --client claude-code"));
        assert!(!command.contains('\\'));
        assert!(is_our_hook(&command, "claude-code"));
        assert!(!is_our_hook(&command, "claude-code-2"));
        assert!(!is_our_hook("node guard.mjs --client claude-code", "claude-code"));
    }

    #[test]
    fn claude_code_keeps_every_other_setting_and_hook_and_round_trips() {
        let dirs = dirs("claude");
        std::fs::create_dir_all(&dirs.claude).unwrap();
        let settings = dirs.claude.join("settings.json");
        let original = r#"{
  "theme": "dark",
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "my-lint" }] }
    ],
    "Stop": [{ "hooks": [{ "type": "command", "command": "notify" }] }]
  }
}
"#;
        std::fs::write(&settings, original).unwrap();
        let md = dirs.claude.join("CLAUDE.md");
        std::fs::write(&md, "# Mine\n\nKeep this.\n").unwrap();

        apply(&dirs, Agent::ClaudeCode, "claude-code", true, false, &exe()).unwrap();
        let saved: Value = serde_json::from_str(&read(&settings)).unwrap();
        assert_eq!(saved["theme"], "dark");
        assert_eq!(saved["hooks"]["Stop"][0]["hooks"][0]["command"], "notify");
        let groups = saved["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0]["hooks"][0]["command"], "my-lint");
        assert_eq!(groups[1]["matcher"], HOOK_MATCHER);
        assert!(groups[1]["hooks"][0]["command"].as_str().unwrap().contains("--mcp-guard --client claude-code"));
        assert!(read(&md).starts_with("# Mine\n\nKeep this.\n\n<!-- devspro:enforce:start -->"));
        // Backups hold the files as they were.
        assert_eq!(read(&backup_path(&settings)), original);
        assert_eq!(read(&backup_path(&md)), "# Mine\n\nKeep this.\n");

        // Twice is once.
        let once = (read(&settings), read(&md));
        assert!(apply(&dirs, Agent::ClaudeCode, "claude-code", true, false, &exe()).unwrap().contains("already"));
        assert_eq!((read(&settings), read(&md)), once);

        // Off restores both files exactly.
        apply(&dirs, Agent::ClaudeCode, "claude-code", false, false, &exe()).unwrap();
        let restored: Value = serde_json::from_str(&read(&settings)).unwrap();
        assert_eq!(restored, serde_json::from_str::<Value>(original).unwrap());
        assert_eq!(read(&md), "# Mine\n\nKeep this.\n");
        assert!(apply(&dirs, Agent::ClaudeCode, "claude-code", false, false, &exe()).unwrap().contains("already"));
        let _ = std::fs::remove_dir_all(dirs.claude.parent().unwrap());
    }

    #[test]
    fn files_devspro_created_are_removed_again() {
        let dirs = dirs("fresh");
        apply(&dirs, Agent::ClaudeCode, "claude-code", true, false, &exe()).unwrap();
        assert!(dirs.claude.join("settings.json").exists());
        assert!(read(&dirs.claude.join("CLAUDE.md")).contains(BLOCK_END));
        apply(&dirs, Agent::ClaudeCode, "claude-code", false, false, &exe()).unwrap();
        assert!(!dirs.claude.join("settings.json").exists());
        assert!(!dirs.claude.join("CLAUDE.md").exists());
        let _ = std::fs::remove_dir_all(dirs.claude.parent().unwrap());
    }

    #[test]
    fn codex_and_gemini_get_only_the_block() {
        let dirs = dirs("others");
        std::fs::create_dir_all(&dirs.codex).unwrap();
        std::fs::write(dirs.codex.join("AGENTS.md"), "Be brief.").unwrap();
        apply(&dirs, Agent::Codex, "codex-cli", true, false, &exe()).unwrap();
        apply(&dirs, Agent::GeminiCli, "gemini-cli", true, false, &exe()).unwrap();
        assert!(read(&dirs.codex.join("AGENTS.md")).starts_with("Be brief.\n\n<!-- devspro"));
        assert!(read(&dirs.gemini.join("GEMINI.md")).contains("devspro` MCP server"));
        assert!(!dirs.claude.exists());
        apply(&dirs, Agent::Codex, "codex-cli", false, false, &exe()).unwrap();
        assert!(!read(&dirs.codex.join("AGENTS.md")).contains("devspro"));
        assert!(apply(&dirs, Agent::Cursor, "cursor", true, false, &exe()).is_err());
        let _ = std::fs::remove_dir_all(dirs.claude.parent().unwrap());
    }

    #[test]
    fn another_client_keeps_the_shared_rule_and_its_own_hook() {
        let dirs = dirs("shared");
        apply(&dirs, Agent::ClaudeCode, "claude-code", true, false, &exe()).unwrap();
        apply(&dirs, Agent::ClaudeCode, "claude-code-2", true, false, &exe()).unwrap();
        apply(&dirs, Agent::ClaudeCode, "claude-code", false, true, &exe()).unwrap();
        let saved: Value = serde_json::from_str(&read(&dirs.claude.join("settings.json"))).unwrap();
        let groups = saved["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert!(groups[0]["hooks"][0]["command"].as_str().unwrap().ends_with("--client claude-code-2"));
        assert_eq!(read(&dirs.claude.join("CLAUDE.md")).matches(BLOCK_START).count(), 1);
        let _ = std::fs::remove_dir_all(dirs.claude.parent().unwrap());
    }

    #[test]
    fn json_with_comments_is_left_alone() {
        let dirs = dirs("comments");
        std::fs::create_dir_all(&dirs.claude).unwrap();
        let original = "{\n  // mine\n}";
        std::fs::write(dirs.claude.join("settings.json"), original).unwrap();
        assert!(apply(&dirs, Agent::ClaudeCode, "claude-code", true, false, &exe()).unwrap_err().contains("left it alone"));
        assert_eq!(read(&dirs.claude.join("settings.json")), original);
        let _ = std::fs::remove_dir_all(dirs.claude.parent().unwrap());
    }

    #[test]
    fn blocks_are_replaced_in_place() {
        let old = format!("a\n\n{BLOCK_START}\nold\n{BLOCK_END}\n\nb\n");
        let new = set_block(&old, Some("NEW"));
        assert_eq!(new, "a\n\nNEW\n\nb\n");
        assert_eq!(set_block(&old, None), "a\n\nb\n");
        assert_eq!(set_block("", None), "");
    }
}
