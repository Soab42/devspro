//! Small read-only tools of modules with nothing else exposed: AI agents,
//! the updater (never download / install: those restart the app) and remote
//! desktops (saved passwords are not part of what the list returns).

use super::super::registry::{block_on, no_arguments, to_value, Tier, Tool};
use crate::modules::{ai, remote_desktop, updater};
use tauri::Manager;

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "ai_agents_list",
            title: "List AI coding agents",
            description: "AI coding agent CLIs DevsPro knows (built-in catalog plus the user's custom ones): \
                          id, name, vendor, command, whether it is installed and where it resolved, and how \
                          to install it.",
            module: "ai",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| ai::ai_agents_list(app.state()).and_then(to_value),
        },
        Tool {
            name: "updater_status",
            title: "DevsPro update status",
            description: "DevsPro's current version, how it was installed, whether automatic update checks are \
                          on, the result of the last check, and whether an update is downloading or ready.",
            module: "settings",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| updater::updater_status(app.clone(), app.state()).and_then(to_value),
        },
        Tool {
            name: "updater_check",
            title: "Check for a DevsPro update",
            description: "Asks DevsPro's update feed whether a newer version exists and returns the current and \
                          latest version, whether it can be installed, and the release notes. Downloads and \
                          installs nothing.",
            module: "settings",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| block_on(updater::updater_check(app.clone())).and_then(to_value),
        },
        Tool {
            name: "remote_desktop_list",
            title: "List remote desktops",
            description: "Saved VNC and RDP connections: id, name, protocol, host, port, username, domain and \
                          display options. Passwords are never returned.",
            module: "remote-desktop",
            tier: Tier::Read,
            input_schema: no_arguments,
            handler: |app, _args| remote_desktop::connections::remote_desktop_list(app.state()).and_then(to_value),
        },
    ]
}
