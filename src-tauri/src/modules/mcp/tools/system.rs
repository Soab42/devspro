use super::super::registry::{no_arguments, to_value, Tier, Tool};
use crate::modules::system;
use tauri::Manager;

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "system_info",
        title: "System overview",
        description: "CPU, memory, disk and OS details of this machine, as DevsPro's Dashboard shows them. \
                      CPU usage is measured since the previous call, so the first call may read low.",
        module: "dashboard",
        tier: Tier::Read,
        input_schema: no_arguments,
        handler: |app, _args| to_value(system::system_info_snapshot(app.state())),
    }]
}
