//! MCP: lets AI agents (Claude Code, Codex, Gemini CLI, Cursor…) use DevsPro's
//! features through tool calls — and only through tool calls. An agent gets no
//! shell, no database file and no code; every tool runs one of the same Rust
//! functions the UI invokes, behind a policy gate.
//!
//! Agents connect over stdio: their MCP config runs `devspro --mcp-stdio`, a
//! small bridge (`bridge`) that never starts Tauri. It answers what it can on
//! its own and, when a tool is actually called, starts DevsPro in the background
//! (`--background`) if it isn't running, then forwards the call to the server
//! inside the app over loopback.

pub mod bridge;

use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// The bridge runs instead of the app when this is among the arguments.
pub const STDIO_FLAG: &str = "--mcp-stdio";

/// Starts DevsPro to the tray with no window: how the bridge launches it.
pub const BACKGROUND_FLAG: &str = "--background";

pub fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().skip(1).any(|a| a == flag)
}

/// Whether this process was started with `--background`.
pub fn launched_in_background() -> bool {
    has_flag(&std::env::args().collect::<Vec<_>>(), BACKGROUND_FLAG)
}

/// Sent after an agent changes something, so a page that is open shows it
/// without the user refreshing. `module` is the frontend's module id
/// (`src/app/ModuleRegistry.ts`), e.g. "workers".
pub const CHANGED_EVENT: &str = "mcp://changed";

#[derive(Debug, Clone, Serialize)]
pub struct Changed<'a> {
    pub module: &'a str,
}

pub fn notify_changed(app: &AppHandle, module: &str) {
    let _ = app.emit(CHANGED_EVENT, Changed { module });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_are_found_after_the_program_name_only() {
        assert!(has_flag(&args(&["devspro", "--background"]), BACKGROUND_FLAG));
        assert!(has_flag(&args(&["devspro", "--x", "--mcp-stdio"]), STDIO_FLAG));
        assert!(!has_flag(&args(&["devspro"]), BACKGROUND_FLAG));
        // argv[0] is the program, never a flag, even if a path happens to match.
        assert!(!has_flag(&args(&["--background"]), BACKGROUND_FLAG));
    }
}
