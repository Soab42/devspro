//! Paired agents. Pairing is the user's consent, given once in DevsPro: it
//! creates a client with its own token and scope. The token goes into a file
//! only this OS user can read (the bridge reads it there); the database keeps
//! only its SHA-256, which is enough because the token is 32 random bytes.
//! Revoking deletes the file and marks the row, so the next call is refused.

use super::connect::Agent;
use super::paths;
use super::registry::Tier;
use rand_core::{OsRng, RngCore};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Appended to `db::later_migrations`.
pub const MIGRATION_MCP: &str = r#"
CREATE TABLE mcp_clients (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    -- JSON array of module ids, or NULL for every module.
    modules TEXT,
    -- JSON array of tiers.
    tiers TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT,
    revoked_at TEXT
);
CREATE TABLE mcp_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    client_id TEXT NOT NULL,
    tool TEXT NOT NULL,
    arguments TEXT NOT NULL,
    outcome TEXT NOT NULL,
    message TEXT,
    duration_ms INTEGER NOT NULL
);
CREATE INDEX mcp_audit_at ON mcp_audit (at);
"#;

/// Appended to `db::later_migrations` after `MIGRATION_MCP`: the tools the
/// user said "always allow" for, per client (a JSON array of tool names).
pub const MIGRATION_MCP_ALWAYS_ALLOW: &str =
    "ALTER TABLE mcp_clients ADD COLUMN always_allow TEXT NOT NULL DEFAULT '[]';";

/// Appended to `db::later_migrations` after `MIGRATION_MCP_ALWAYS_ALLOW`:
/// how the client's tools are laid out (`ToolMode`). Existing pairings become
/// grouped too.
pub const MIGRATION_MCP_TOOL_MODE: &str =
    "ALTER TABLE mcp_clients ADD COLUMN tool_mode TEXT NOT NULL DEFAULT 'grouped';";

/// Appended to `db::later_migrations` after `MIGRATION_MCP_TOOL_MODE`:
/// whether "Enforce DevsPro first" is on for the client (see `enforce`).
pub const MIGRATION_MCP_ENFORCE: &str = "ALTER TABLE mcp_clients ADD COLUMN enforce INTEGER NOT NULL DEFAULT 0;";

/// How an agent sees DevsPro's tools (see `grouped`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolMode {
    /// About 16 tools, one per area, each with an `action`: far fewer tokens
    /// of tool definitions in the agent's context.
    #[default]
    Grouped,
    /// Every tool on its own, so the agent's own permission prompts can allow
    /// each one separately.
    Full,
}

impl ToolMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolMode::Grouped => "grouped",
            ToolMode::Full => "full",
        }
    }

    /// The stored value; anything unknown is the default.
    pub fn parse(raw: &str) -> ToolMode {
        if raw == "full" {
            ToolMode::Full
        } else {
            ToolMode::Grouped
        }
    }
}

/// Modules an agent gets only when the user names them: agents already have
/// their own file and git tools, and .env files hold secrets. "Every module"
/// (`modules: None`) leaves these out.
pub const OPTIONAL_MODULES: [&str; 2] = ["file-manager", "env-diff"];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    pub id: String,
    pub name: String,
    /// None: every module except `OPTIONAL_MODULES`. A list grants exactly
    /// the modules in it, optional ones included.
    pub modules: Option<Vec<String>>,
    pub tiers: Vec<Tier>,
    /// Tools that run without asking each time (the user chose "Always allow").
    pub always_allow: Vec<String>,
    pub tool_mode: ToolMode,
    /// "Enforce DevsPro first": the agent's own config carries DevsPro's rule
    /// (and, for Claude Code, the guard hook). See `enforce`.
    pub enforce: bool,
    /// Which agent this is, from its name ("Claude Code" → claude-code); None
    /// for a name DevsPro doesn't recognise.
    pub agent: Option<Agent>,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
}

impl Client {
    pub fn always_allows(&self, tool: &str) -> bool {
        self.always_allow.iter().any(|t| t == tool)
    }

    pub fn active(&self) -> bool {
        self.revoked_at.is_none()
    }

    pub fn allows_module(&self, module: &str) -> bool {
        match &self.modules {
            None => !OPTIONAL_MODULES.contains(&module),
            Some(granted) => granted.iter().any(|m| m == module),
        }
    }

    pub fn allows_tier(&self, tier: Tier) -> bool {
        self.tiers.contains(&tier)
    }
}

pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `claude-code` from "Claude Code": the id goes into the agent's config
/// (`--client <id>`) and a file name, so it stays to [a-z0-9-].
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "agent".to_string()
    } else {
        out.chars().take(40).collect()
    }
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 48 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

const COLUMNS: &str = "id, name, modules, tiers, created_at, last_used_at, revoked_at, always_allow, tool_mode, enforce";

fn row_to_client(row: &rusqlite::Row) -> rusqlite::Result<Client> {
    let modules: Option<String> = row.get(2)?;
    let tiers: String = row.get(3)?;
    let always: String = row.get(7)?;
    let tool_mode: String = row.get(8)?;
    let name: String = row.get(1)?;
    Ok(Client {
        id: row.get(0)?,
        agent: Agent::from_client_name(&name),
        name,
        modules: modules.and_then(|m| serde_json::from_str(&m).ok()),
        tiers: serde_json::from_str(&tiers).unwrap_or_default(),
        always_allow: serde_json::from_str(&always).unwrap_or_default(),
        tool_mode: ToolMode::parse(&tool_mode),
        enforce: row.get::<_, i64>(9)? != 0,
        created_at: row.get(4)?,
        last_used_at: row.get(5)?,
        revoked_at: row.get(6)?,
    })
}

fn save_always_allow(conn: &Connection, id: &str, tools: &[String]) -> Result<(), String> {
    conn.execute(
        "UPDATE mcp_clients SET always_allow = ?2 WHERE id = ?1",
        params![id, serde_json::to_string(tools).unwrap_or_else(|_| "[]".into())],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// "Always allow" for one tool from now on.
pub fn add_always_allow(conn: &Connection, id: &str, tool: &str) -> Result<(), String> {
    let client = get(conn, id)?.ok_or_else(|| format!("no agent \"{id}\""))?;
    if client.always_allows(tool) {
        return Ok(());
    }
    let mut tools = client.always_allow;
    tools.push(tool.to_string());
    tools.sort();
    save_always_allow(conn, id, &tools)
}

/// Asks again for `tool`, or for every tool when None.
pub fn forget_always_allow(conn: &Connection, id: &str, tool: Option<&str>) -> Result<Client, String> {
    let client = get(conn, id)?.ok_or_else(|| format!("no agent \"{id}\""))?;
    let tools: Vec<String> = match tool {
        Some(tool) => client.always_allow.into_iter().filter(|t| t != tool).collect(),
        None => Vec::new(),
    };
    save_always_allow(conn, id, &tools)?;
    get(conn, id)?.ok_or_else(|| format!("no agent \"{id}\""))
}

pub fn list(conn: &Connection) -> Result<Vec<Client>, String> {
    let mut stmt = conn
        .prepare(&format!("SELECT {COLUMNS} FROM mcp_clients ORDER BY created_at"))
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], row_to_client).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Client>, String> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM mcp_clients WHERE id = ?1"), [id], row_to_client)
        .optional()
        .map_err(|e| e.to_string())
}

/// The active client this token belongs to.
pub fn authenticate(conn: &Connection, token: &str) -> Result<Option<Client>, String> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM mcp_clients WHERE token_hash = ?1 AND revoked_at IS NULL"),
        [hash_token(token)],
        row_to_client,
    )
    .optional()
    .map_err(|e| e.to_string())
}

/// Pairs a new agent. Returns the client and its token (which the caller
/// writes to the token file; see `pair`).
fn insert(
    conn: &Connection,
    name: &str,
    modules: Option<Vec<String>>,
    tiers: Vec<Tier>,
    tool_mode: ToolMode,
) -> Result<(Client, String), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("give the agent a name".to_string());
    }
    // An id already taken — even by a revoked client — gets a number, so a
    // re-paired agent never inherits the old one's audit history by accident.
    let base = slug(name);
    let mut id = base.clone();
    let mut n = 2;
    while get(conn, &id)?.is_some() {
        id = format!("{base}-{n}");
        n += 1;
    }
    let token = new_token();
    let now = chrono::Local::now().to_rfc3339();
    conn.execute(
        "INSERT INTO mcp_clients (id, name, token_hash, modules, tiers, created_at, tool_mode)          VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            name,
            hash_token(&token),
            modules.as_ref().map(|m| serde_json::to_string(m).unwrap_or_default()),
            serde_json::to_string(&tiers).unwrap_or_default(),
            now,
            tool_mode.as_str(),
        ],
    )
    .map_err(|e| e.to_string())?;
    let client = get(conn, &id)?.ok_or("the new client wasn't saved")?;
    Ok((client, token))
}

/// Pairs a new agent and writes its token file.
pub fn pair(
    conn: &Connection,
    app_data: &Path,
    name: &str,
    modules: Option<Vec<String>>,
    tiers: Vec<Tier>,
    tool_mode: ToolMode,
) -> Result<Client, String> {
    let (client, token) = insert(conn, name, modules, tiers, tool_mode)?;
    if let Err(e) = write_token(app_data, &client.id, &token) {
        let _ = conn.execute("DELETE FROM mcp_clients WHERE id = ?1", [&client.id]);
        return Err(e);
    }
    Ok(client)
}

fn write_token(app_data: &Path, id: &str, token: &str) -> Result<(), String> {
    let file = paths::token_file(app_data, id);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file, token).map_err(|e| format!("could not save the agent's token: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// What the bridge sends: the token file's contents.
pub fn read_token(app_data: &Path, id: &str) -> Result<String, String> {
    if !valid_id(id) {
        return Err(format!("\"{id}\" is not a valid client id"));
    }
    std::fs::read_to_string(paths::token_file(app_data, id))
        .map(|t| t.trim().to_string())
        .map_err(|_| {
            format!("this agent isn't paired with DevsPro (no token for client \"{id}\"); pair it in DevsPro → MCP Server")
        })
}

pub fn update_scope(conn: &Connection, id: &str, modules: Option<Vec<String>>, tiers: Vec<Tier>) -> Result<Client, String> {
    let changed = conn
        .execute(
            "UPDATE mcp_clients SET modules = ?2, tiers = ?3 WHERE id = ?1",
            params![
                id,
                modules.as_ref().map(|m| serde_json::to_string(m).unwrap_or_default()),
                serde_json::to_string(&tiers).unwrap_or_default(),
            ],
        )
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err(format!("no agent \"{id}\""));
    }
    get(conn, id)?.ok_or_else(|| format!("no agent \"{id}\""))
}

pub fn set_tool_mode(conn: &Connection, id: &str, mode: ToolMode) -> Result<Client, String> {
    let changed = conn
        .execute("UPDATE mcp_clients SET tool_mode = ?2 WHERE id = ?1", params![id, mode.as_str()])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err(format!("no agent \"{id}\""));
    }
    get(conn, id)?.ok_or_else(|| format!("no agent \"{id}\""))
}

pub fn set_enforce(conn: &Connection, id: &str, on: bool) -> Result<Client, String> {
    let changed = conn
        .execute("UPDATE mcp_clients SET enforce = ?2 WHERE id = ?1", params![id, on as i64])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err(format!("no agent \"{id}\""));
    }
    get(conn, id)?.ok_or_else(|| format!("no agent \"{id}\""))
}

pub fn revoke(conn: &Connection, app_data: &Path, id: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE mcp_clients SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        params![id, chrono::Local::now().to_rfc3339()],
    )
    .map_err(|e| e.to_string())?;
    if valid_id(id) {
        let _ = std::fs::remove_file(paths::token_file(app_data, id));
    }
    Ok(())
}

pub fn touch(conn: &Connection, id: &str) {
    let _ = conn.execute(
        "UPDATE mcp_clients SET last_used_at = ?2 WHERE id = ?1",
        params![id, chrono::Local::now().to_rfc3339()],
    );
}

#[cfg(test)]
pub(crate) fn test_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::db::migrate(&conn).unwrap();
    conn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_file_and_flag_safe() {
        assert_eq!(slug("Claude Code"), "claude-code");
        assert_eq!(slug("  Codex CLI (work) "), "codex-cli-work");
        assert_eq!(slug("!!!"), "agent");
        assert!(valid_id(&slug("Gemini/../../etc")));
    }

    #[test]
    fn pairing_authenticates_by_token_and_revoking_stops_it() {
        let conn = test_db();
        let (client, token) = insert(&conn, "Claude Code", None, Tier::DEFAULT_GRANT.to_vec(), ToolMode::Grouped).unwrap();
        assert_eq!(client.id, "claude-code");
        assert!(client.allows_module("docker"));
        assert!(!client.allows_tier(Tier::Secret));
        assert_eq!(authenticate(&conn, &token).unwrap().unwrap().id, "claude-code");
        assert!(authenticate(&conn, "wrong").unwrap().is_none());

        let dir = std::env::temp_dir().join(format!("devspro-mcp-clients-{}", std::process::id()));
        revoke(&conn, &dir, "claude-code").unwrap();
        assert!(authenticate(&conn, &token).unwrap().is_none());
        assert!(!get(&conn, "claude-code").unwrap().unwrap().active());
    }

    #[test]
    fn always_allow_rules_are_added_once_and_forgotten() {
        let conn = test_db();
        let (client, _) = insert(&conn, "Codex", None, Tier::DEFAULT_GRANT.to_vec(), ToolMode::Grouped).unwrap();
        assert!(client.always_allow.is_empty());
        add_always_allow(&conn, "codex", "workers_delete").unwrap();
        add_always_allow(&conn, "codex", "workers_delete").unwrap();
        add_always_allow(&conn, "codex", "redis_flush_db").unwrap();
        let client = get(&conn, "codex").unwrap().unwrap();
        assert_eq!(client.always_allow, vec!["redis_flush_db", "workers_delete"]);
        assert!(client.always_allows("workers_delete"));
        let client = forget_always_allow(&conn, "codex", Some("workers_delete")).unwrap();
        assert_eq!(client.always_allow, vec!["redis_flush_db"]);
        assert!(forget_always_allow(&conn, "codex", None).unwrap().always_allow.is_empty());
    }

    #[test]
    fn optional_modules_need_naming() {
        let conn = test_db();
        let (all, _) = insert(&conn, "All", None, vec![Tier::Read], ToolMode::Grouped).unwrap();
        assert!(all.allows_module("docker"));
        assert!(!all.allows_module("file-manager"));
        assert!(!all.allows_module("env-diff"));
        let (named, _) = insert(&conn, "Named", Some(vec!["file-manager".into()]), vec![Tier::Read], ToolMode::Grouped).unwrap();
        assert!(named.allows_module("file-manager"));
        assert!(!named.allows_module("env-diff"));
    }

    #[test]
    fn a_taken_id_gets_a_number_even_after_revoking() {
        let conn = test_db();
        let dir = std::env::temp_dir().join(format!("devspro-mcp-ids-{}", std::process::id()));
        insert(&conn, "Codex", None, vec![Tier::Read], ToolMode::Grouped).unwrap();
        revoke(&conn, &dir, "codex").unwrap();
        let (again, _) = insert(&conn, "Codex", None, vec![Tier::Read], ToolMode::Grouped).unwrap();
        assert_eq!(again.id, "codex-2");
    }

    #[test]
    fn scope_limits_modules_and_tokens_are_stored_hashed() {
        let conn = test_db();
        let (client, token) = insert(&conn, "Cursor", Some(vec!["docker".into()]), vec![Tier::Read], ToolMode::Grouped).unwrap();
        assert!(client.allows_module("docker"));
        assert!(!client.allows_module("workers"));
        let stored: String =
            conn.query_row("SELECT token_hash FROM mcp_clients WHERE id = 'cursor'", [], |r| r.get(0)).unwrap();
        assert_ne!(stored, token);
        assert_eq!(stored, hash_token(&token));
        let widened = update_scope(&conn, "cursor", None, vec![Tier::Read, Tier::Write]).unwrap();
        assert!(widened.allows_module("workers"));
    }

    #[test]
    fn tool_mode_defaults_to_grouped_and_can_change() {
        let conn = test_db();
        let (grouped, _) = insert(&conn, "Codex", None, vec![Tier::Read], ToolMode::Grouped).unwrap();
        assert_eq!(grouped.tool_mode, ToolMode::Grouped);
        let (full, _) = insert(&conn, "Cursor", None, vec![Tier::Read], ToolMode::Full).unwrap();
        assert_eq!(full.tool_mode, ToolMode::Full);
        assert_eq!(set_tool_mode(&conn, "codex", ToolMode::Full).unwrap().tool_mode, ToolMode::Full);
        assert_eq!(get(&conn, "codex").unwrap().unwrap().tool_mode, ToolMode::Full);
        assert!(set_tool_mode(&conn, "nobody", ToolMode::Full).is_err());
        // A row written before the column existed reads as grouped.
        conn.execute(
            "INSERT INTO mcp_clients (id, name, token_hash, tiers, created_at) VALUES ('old', 'Old', 'x', '[]', 'now')",
            [],
        )
        .unwrap();
        assert_eq!(get(&conn, "old").unwrap().unwrap().tool_mode, ToolMode::Grouped);
        assert_eq!(serde_json::to_value(ToolMode::Full).unwrap(), "full");
        assert_eq!(ToolMode::parse("nonsense"), ToolMode::Grouped);
    }

    #[test]
    fn enforce_is_off_by_default_and_the_agent_comes_from_the_name() {
        let conn = test_db();
        let (client, _) = insert(&conn, "Claude Code", None, vec![Tier::Read], ToolMode::Grouped).unwrap();
        assert!(!client.enforce);
        assert_eq!(client.agent, Some(Agent::ClaudeCode));
        assert!(set_enforce(&conn, "claude-code", true).unwrap().enforce);
        assert!(!set_enforce(&conn, "claude-code", false).unwrap().enforce);
        assert!(set_enforce(&conn, "nobody", true).is_err());
        let (custom, _) = insert(&conn, "My bot", None, vec![Tier::Read], ToolMode::Grouped).unwrap();
        assert_eq!(custom.agent, None);
        assert_eq!(serde_json::to_value(&client).unwrap()["agent"], "claude-code");
    }

    #[test]
    fn token_files_round_trip_and_bad_ids_are_refused() {
        let dir = std::env::temp_dir().join(format!("devspro-mcp-token-{}", std::process::id()));
        write_token(&dir, "codex", "abc123\n").unwrap();
        assert_eq!(read_token(&dir, "codex").unwrap(), "abc123");
        assert!(read_token(&dir, "../settings").is_err());
        assert!(read_token(&dir, "missing").unwrap_err().contains("isn't paired"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
