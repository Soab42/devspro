//! One file per DevsPro module. A handler calls the module's existing
//! `#[tauri::command]` function, with its `State` taken from the AppHandle,
//! so the UI and agents always go through the same code.

pub mod docker;
pub mod llm_traces;
pub mod scheduled;
pub mod system;
pub mod workers;
