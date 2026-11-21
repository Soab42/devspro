use super::super::registry::{no_arguments, to_value, Tier, Tool};
use crate::modules::workers;
use tauri::Manager;

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "workers_list",
        title: "List workers",
        description: "DevsPro's background workers (long-running commands such as queue workers or dev \
                      servers): id, name, command, working directory and whether each is running now.",
        module: "workers",
        tier: Tier::Read,
        input_schema: no_arguments,
        handler: |app, _args| workers::workers_list(app.state(), app.state()).and_then(to_value),
    }]
}
