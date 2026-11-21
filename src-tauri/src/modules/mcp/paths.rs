//! Where MCP keeps its files, found the same way from the app and from the
//! bridge. The bridge never starts Tauri, so it can't ask Tauri's path
//! resolver; it rebuilds the app data dir the way Tauri does — the platform's
//! data directory joined with the bundle identifier — and the app checks at
//! startup that the two agree (`check_matches`).
//!
//! Layout under `<app data>/mcp/`:
//! - `settings.json`   — on/off, port, lock mode (`settings.rs`)
//! - `runtime.json`    — the running server's port and pid; gone when it stops
//! - `paused`          — exists while the user has blocked agents from starting DevsPro
//! - `clients/<id>.token` — each paired agent's token (the database keeps only a hash)

use std::path::{Path, PathBuf};

/// `identifier` in tauri.conf.json (a test keeps the two equal).
pub const IDENTIFIER: &str = "com.codevionix.devspro";

/// The platform's per-user data directory, as Tauri (via the `dirs` crate)
/// resolves it.
fn platform_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }
}

/// The app data dir (what Tauri's `app_data_dir()` returns).
pub fn app_data_dir() -> Result<PathBuf, String> {
    platform_data_dir()
        .map(|d| d.join(IDENTIFIER))
        .ok_or_else(|| "could not find this user's data directory".to_string())
}

pub fn mcp_dir(app_data: &Path) -> PathBuf {
    app_data.join("mcp")
}

pub fn settings_file(app_data: &Path) -> PathBuf {
    mcp_dir(app_data).join("settings.json")
}

pub fn runtime_file(app_data: &Path) -> PathBuf {
    mcp_dir(app_data).join("runtime.json")
}

pub fn paused_marker(app_data: &Path) -> PathBuf {
    mcp_dir(app_data).join("paused")
}

pub fn clients_dir(app_data: &Path) -> PathBuf {
    mcp_dir(app_data).join("clients")
}

pub fn token_file(app_data: &Path, client_id: &str) -> PathBuf {
    clients_dir(app_data).join(format!("{client_id}.token"))
}

/// The SQLite file `db::open` creates.
pub fn database_file(app_data: &Path) -> PathBuf {
    app_data.join("app.db")
}

/// Logged, not fatal: if the bridge's guess ever drifts from Tauri's, agents
/// can't find the running app, and this line in the log says why.
pub fn check_matches(tauri_app_data: &Path) {
    match app_data_dir() {
        Ok(ours) if ours == tauri_app_data => {}
        Ok(ours) => eprintln!(
            "MCP: the bridge would look for DevsPro's data in {} but the app uses {}; agents won't reach it",
            ours.display(),
            tauri_app_data.display()
        ),
        Err(e) => eprintln!("MCP: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_matches_tauri_conf() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../../../tauri.conf.json")).unwrap();
        assert_eq!(conf["identifier"], IDENTIFIER);
    }

    #[test]
    fn layout_is_under_the_mcp_folder() {
        let root = Path::new("/data/devspro");
        assert_eq!(token_file(root, "codex"), root.join("mcp").join("clients").join("codex.token"));
        assert_eq!(database_file(root), root.join("app.db"));
    }
}
