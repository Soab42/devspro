// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // An agent's MCP config runs `devspro --mcp-stdio`: a small stdio bridge,
    // not the app. Checked before Tauri starts so it opens no window and takes
    // no lock (see modules/mcp/bridge.rs).
    if devspro_lib::is_mcp_stdio_launch() {
        std::process::exit(devspro_lib::run_mcp_bridge());
    }
    devspro_lib::run()
}
