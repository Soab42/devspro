//! MCP settings: a JSON file rather than the `settings` table, because the
//! bridge reads it too (to answer "is MCP on?" without starting the app).
//! Not part of a backup's secrets: there are none in here.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// When a paired agent may use DevsPro while the lock screen is up. The lock
/// screen is a privacy convenience, not the app's security boundary (see
/// `auth`), so by default it doesn't stop agents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LockMode {
    /// Locked or not.
    #[default]
    Always,
    /// Once DevsPro has been unlocked since it started; locking later
    /// doesn't stop them.
    AfterFirstUnlock,
    /// Never while locked.
    Never,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpSettings {
    /// Off until the user turns it on. While off, the bridge won't start
    /// DevsPro and the server doesn't listen.
    pub enabled: bool,
    /// Loopback port the bridge forwards to. The next free one is used if
    /// it's taken, and the one in use is written to `runtime.json`.
    pub port: u16,
    pub lock_mode: LockMode,
    /// Tools that return passwords and other credentials. Each client must
    /// also be granted the secret tier.
    pub allow_secrets: bool,
}

impl Default for McpSettings {
    fn default() -> Self {
        McpSettings { enabled: false, port: 4319, lock_mode: LockMode::Always, allow_secrets: false }
    }
}

/// Missing or unreadable means the defaults (so: off).
pub fn load(app_data: &Path) -> McpSettings {
    std::fs::read_to_string(super::paths::settings_file(app_data))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(app_data: &Path, settings: &McpSettings) -> Result<(), String> {
    let file = super::paths::settings_file(app_data);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(&file, text).map_err(|e| format!("could not save MCP settings: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_means_off() {
        let dir = std::env::temp_dir().join(format!("devspro-mcp-settings-{}", std::process::id()));
        assert!(!load(&dir).enabled);
    }

    #[test]
    fn round_trips_and_fills_new_fields_with_defaults() {
        let dir = std::env::temp_dir().join(format!("devspro-mcp-settings-rt-{}", std::process::id()));
        let settings = McpSettings { enabled: true, port: 5000, lock_mode: LockMode::Never, allow_secrets: true };
        save(&dir, &settings).unwrap();
        assert_eq!(load(&dir), settings);
        // A file from an older build lacks later fields.
        std::fs::write(super::super::paths::settings_file(&dir), r#"{"enabled":true}"#).unwrap();
        let old = load(&dir);
        assert!(old.enabled);
        assert_eq!(old.port, 4319);
        assert_eq!(old.lock_mode, LockMode::Always);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
