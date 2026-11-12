//! Unlocking a profile with Windows Hello (face, fingerprint or PIN) instead
//! of its password. Off per profile until switched on in Settings; switching
//! it on asks Hello once, so it is known to work before the lock screen relies
//! on it. The password keeps working either way.
//!
//! Like the password itself (see the module docs above), this proves no more
//! than the Windows account already does, which is what the lock is for.
//! Elsewhere `available` is false and the option isn't offered.

use serde::Serialize;
use tauri::State;

use super::model::Profile;

/// `auth.hello.<profile id>` = "1" while Windows Hello can unlock that profile.
fn key(profile_id: &str) -> String {
    format!("auth.hello.{profile_id}")
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HelloStatus {
    /// This machine has Windows Hello set up.
    pub available: bool,
    /// It may unlock this profile.
    pub enabled: bool,
}

fn enabled(conn: &rusqlite::Connection, profile_id: &str) -> bool {
    crate::modules::settings::get(conn, &key(profile_id)).as_deref() == Some("1")
}

fn profile(conn: &rusqlite::Connection, profile_id: &str) -> Result<Profile, String> {
    conn.query_row(
        &format!("SELECT {} FROM profiles WHERE id = ?1", super::PROFILE_COLUMNS),
        [profile_id],
        super::row_to_profile,
    )
    .map_err(|_| "that profile no longer exists".to_string())
}

#[tauri::command(async)]
pub fn auth_hello_status(db: State<crate::db::Db>, profile_id: String) -> Result<HelloStatus, String> {
    let available = platform::available();
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    Ok(HelloStatus { available, enabled: available && enabled(&conn, &profile_id) })
}

/// Turns Hello unlock on (after one successful Hello check) or off.
#[tauri::command(async)]
pub fn auth_set_hello(
    app: tauri::AppHandle,
    db: State<crate::db::Db>,
    profile_id: String,
    on: bool,
) -> Result<HelloStatus, String> {
    if on {
        {
            let conn = db.0.lock().map_err(|e| e.to_string())?;
            if !profile(&conn, &profile_id)?.has_password {
                return Err("this profile has no password, so it opens without asking".to_string());
            }
        }
        // The database isn't held while the Hello prompt is up.
        platform::verify(&app, "Allow Windows Hello to unlock DevsPro")?;
    }
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    if on {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, '1') ON CONFLICT(key) DO UPDATE SET value = '1'",
            [key(&profile_id)],
        )
    } else {
        conn.execute("DELETE FROM settings WHERE key = ?1", [key(&profile_id)])
    }
    .map_err(|e| e.to_string())?;
    Ok(HelloStatus { available: platform::available(), enabled: on })
}

/// The lock screen's "Unlock with Windows Hello": opens the profile once
/// Hello says it's the account's owner.
#[tauri::command(async)]
pub fn auth_unlock_with_hello(
    app: tauri::AppHandle,
    db: State<crate::db::Db>,
    profile_id: String,
) -> Result<Profile, String> {
    {
        let conn = db.0.lock().map_err(|e| e.to_string())?;
        if !enabled(&conn, &profile_id) {
            return Err("Windows Hello isn't turned on for this profile".to_string());
        }
    }
    platform::verify(&app, "Unlock DevsPro")?;
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let opened = profile(&conn, &profile_id)?;
    super::persist_session(&conn, &opened.id).map_err(|e| e.to_string())?;
    Ok(opened)
}

#[cfg(windows)]
mod platform {
    use tauri::Manager;
    use windows::core::{factory, HSTRING};
    use windows_future::IAsyncOperation;
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;

    pub fn available() -> bool {
        UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|op| op.get())
            .map(|a| a == UserConsentVerifierAvailability::Available)
            .unwrap_or(false)
    }

    /// Puts up the Hello prompt over the main window (through the interop
    /// interface: a desktop app's prompt would otherwise open behind it) and
    /// waits for the answer.
    pub fn verify(app: &tauri::AppHandle, message: &str) -> Result<(), String> {
        let window = app.get_webview_window("main").ok_or("the main window isn't open")?;
        let hwnd = HWND(window.hwnd().map_err(|e| e.to_string())?.0 as _);
        let interop: IUserConsentVerifierInterop =
            factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(|e| e.message())?;
        let result: UserConsentVerificationResult = unsafe {
            interop.RequestVerificationForWindowAsync::<IAsyncOperation<UserConsentVerificationResult>>(
                hwnd,
                &HSTRING::from(message),
            )
        }
        .and_then(|op| op.get())
        .map_err(|e| e.message())?;
        match result {
            UserConsentVerificationResult::Verified => Ok(()),
            UserConsentVerificationResult::Canceled => Err("Windows Hello was cancelled".to_string()),
            UserConsentVerificationResult::DeviceNotPresent | UserConsentVerificationResult::NotConfiguredForUser => {
                Err("Windows Hello isn't set up on this computer (Settings → Accounts → Sign-in options)".to_string())
            }
            UserConsentVerificationResult::DisabledByPolicy => Err("Windows Hello is turned off by policy here".to_string()),
            UserConsentVerificationResult::DeviceBusy => Err("Windows Hello is busy; try again".to_string()),
            UserConsentVerificationResult::RetriesExhausted => Err("Too many tries; use the password".to_string()),
            _ => Err("Windows Hello didn't confirm it's you".to_string()),
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn available() -> bool {
        false
    }

    pub fn verify(_app: &tauri::AppHandle, _message: &str) -> Result<(), String> {
        Err("Windows Hello is only on Windows".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for m in super::super::migrations() {
            conn.execute_batch(m).unwrap();
        }
        conn
    }

    #[test]
    fn the_setting_is_per_profile_and_off_by_default() {
        let conn = db();
        let a = super::super::create_profile(&conn, "A", "secret1").unwrap();
        let b = super::super::create_profile(&conn, "B", "secret2").unwrap();
        assert!(!enabled(&conn, &a.id));
        conn.execute("INSERT INTO settings (key, value) VALUES (?1, '1')", [key(&a.id)]).unwrap();
        assert!(enabled(&conn, &a.id));
        assert!(!enabled(&conn, &b.id));
    }

    #[test]
    fn a_missing_profile_is_refused() {
        let conn = db();
        assert!(profile(&conn, "nope").is_err());
    }
}
