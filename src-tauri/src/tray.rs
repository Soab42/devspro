//! System tray icon + autostart. Kept out of `modules/` since it isn't a feature page,
//! just app-shell plumbing that `lib.rs` wires up alongside the window.

use crate::db::Db;
use crate::modules::settings;
use tauri::menu::{CheckMenuItem, CheckMenuItemBuilder, MenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_autostart::ManagerExt;

/// The tray's "Pause AI agent access" item, kept to show the current state
/// when it changes elsewhere.
struct PauseItem(CheckMenuItem<Wry>);

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let pause = CheckMenuItemBuilder::with_id("mcp_pause", "Pause AI agent access")
        .checked(crate::modules::mcp::is_paused(app))
        .build(app)?;
    let menu = MenuBuilder::new(app)
        .text("show", "Show DevsPro")
        .separator()
        .item(&pause)
        .separator()
        .text("quit", "Quit")
        .build()?;
    app.manage(PauseItem(pause));

    let icon = app
        .default_window_icon()
        .cloned()
        .expect("app bundle icon missing; tray icon needs one");

    TrayIconBuilder::new()
        .icon(icon)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main_window(app),
            "mcp_pause" => {
                // The item has already toggled itself.
                let paused = app.state::<PauseItem>().0.is_checked().unwrap_or(false);
                if let Err(e) = crate::modules::mcp::set_paused(app, paused) {
                    eprintln!("MCP: {e}");
                }
            }
            // Asks first when AI agents are using DevsPro.
            "quit" => crate::modules::mcp::request_quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn set_pause_checked(app: &AppHandle, paused: bool) {
    if let Some(item) = app.try_state::<PauseItem>() {
        let _ = item.0.set_checked(paused);
    }
}

/// The user's setting, or MCP being on: agents can only reach DevsPro while
/// it runs, so with MCP on, closing the window keeps it in the tray.
pub fn close_to_tray_enabled(app: &AppHandle) -> bool {
    let setting = {
        let db = app.state::<Db>();
        let Ok(conn) = db.0.lock() else {
            return false;
        };
        settings::get(&conn, "close_to_tray").as_deref() == Some("true")
    };
    setting || crate::modules::mcp::keeps_running(app)
}

#[tauri::command(async)]
pub fn autostart_set_enabled(app: AppHandle, enabled: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    if enabled {
        manager.enable().map_err(|e| e.to_string())
    } else {
        manager.disable().map_err(|e| e.to_string())
    }
}

#[tauri::command(async)]
pub fn autostart_is_enabled(app: AppHandle) -> Result<bool, String> {
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}
