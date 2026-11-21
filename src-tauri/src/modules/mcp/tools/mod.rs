//! One file per DevsPro module (or a few small ones). A handler calls the
//! module's existing `#[tauri::command]` function, with its `State` taken from
//! the AppHandle, so the UI and agents always go through the same code.

pub mod apps;
pub mod cleaner;
pub mod data_browser;
pub mod databases;
pub mod docker;
pub mod env_diff;
pub mod file_manager;
pub mod hosts;
pub mod http_client;
pub mod llm_traces;
pub mod logs;
pub mod mailcatcher;
pub mod memory;
pub mod meta;
pub mod misc;
pub mod processes;
pub mod redis;
pub mod scheduled;
pub mod sftp;
pub mod ssh;
pub mod system;
pub mod web_server;
pub mod workers;
