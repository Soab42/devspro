// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // An agent's MCP config runs `devspro --mcp-stdio`: a small stdio bridge,
    // not the app. Checked before Tauri starts so it opens no window and takes
    // no lock (see modules/mcp/bridge.rs).
    if devspro_lib::is_mcp_stdio_launch() {
        std::process::exit(devspro_lib::run_mcp_bridge());
    }
    // Claude Code's PreToolUse hook for "Enforce DevsPro first": one quick
    // answer per tool call, also without Tauri (see modules/mcp/guard.rs).
    if devspro_lib::is_mcp_guard_launch() {
        std::process::exit(devspro_lib::run_mcp_guard());
    }
    devspro_lib::run()
}
