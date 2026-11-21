use super::super::registry::{no_arguments, to_value, Tier, Tool};
use crate::modules::scheduled;
use tauri::Manager;

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "scheduled_list",
        title: "List scheduled tasks",
        description: "DevsPro's scheduled tasks (commands run on a cron-style schedule by the OS scheduler, \
                      so they run even while DevsPro is closed): id, name, schedule, command, enabled, \
                      and the last run.",
        module: "scheduled",
        tier: Tier::Read,
        input_schema: no_arguments,
        handler: |app, _args| scheduled::scheduled_list(app.clone(), app.state()).and_then(to_value),
    }]
}
