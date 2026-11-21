use super::super::clients::OPTIONAL_MODULES;
use super::super::policy::parse_disabled_modules;
use super::super::registry::{no_arguments, tools as all_tools, Tier, Tool};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tauri::Manager;

fn modules(app: &tauri::AppHandle) -> Result<Value, String> {
    let disabled = {
        let db = app.state::<crate::db::Db>();
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        parse_disabled_modules(crate::modules::settings::get(&conn, "disabled_modules").as_deref())
    };
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for tool in all_tools() {
        *counts.entry(tool.module).or_default() += 1;
    }
    let list: Vec<Value> = counts
        .into_iter()
        .map(|(id, tools)| {
            json!({
                "id": id,
                "tools": tools,
                "switched_off": disabled.iter().any(|d| d == id),
                "optional": OPTIONAL_MODULES.contains(&id),
            })
        })
        .collect();
    Ok(json!({ "modules": list }))
}

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        name: "devspro_modules",
        title: "DevsPro modules",
        description: "DevsPro's modules that have tools, how many each has, which ones the user switched off \
                      (their tools refuse until switched back on in DevsPro's settings) and which are optional \
                      (only available to an agent the user granted them to). Tools you can't use are already \
                      missing from your tool list.",
        module: "dashboard",
        tier: Tier::Read,
        input_schema: no_arguments,
        handler: |app, _args| modules(app),
    }]
}
