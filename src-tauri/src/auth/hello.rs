//! Unlocking a profile with the operating system's own check instead of its
//! password: Windows Hello (face, fingerprint or PIN) on Windows, and on Linux
//! "device authentication" through polkit, the desktop's own dialog asking for
//! the user's login password (or fingerprint, where the system's PAM has it).
//! Off per profile until switched on in Settings; switching it on asks once,
//! so it is known to work before the lock screen relies on it. The password
//! keeps working either way.
//!
//! Like the password itself (see the module docs above), this proves no more
//! than the OS account already does, which is what the lock is for. DevsPro
//! never sees the system password, only whether the check passed. Where
//! neither is set up, `available` is false and the option isn't offered.

use serde::Serialize;
use tauri::State;

use super::model::Profile;

/// `auth.hello.<profile id>` = "1" while Windows Hello can unlock that profile.
fn key(profile_id: &str) -> String {
    format!("auth.hello.{profile_id}")
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HelloStatus {
    /// This machine can do the check: Windows Hello is set up, or the polkit
    /// action DevsPro's package installs is there.
    pub available: bool,
    /// It may unlock this profile.
    pub enabled: bool,
    /// Which check it is, for the words the UI uses: "windows-hello" or "system".
    pub kind: &'static str,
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
    Ok(HelloStatus { available, enabled: available && enabled(&conn, &profile_id), kind: platform::KIND })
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
    Ok(HelloStatus { available: platform::available(), enabled: on, kind: platform::KIND })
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

    pub const KIND: &str = "windows-hello";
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

/// polkit: `pkcheck` asks whether this process may perform DevsPro's unlock
/// action, whose policy (shipped in the deb and rpm) is `auth_self`. polkit
/// has the desktop's authentication agent ask for the user's own login
/// password, never an administrator's, and answers only yes or no.
#[cfg(target_os = "linux")]
mod platform {
    use std::process::Command;

    pub const KIND: &str = "system";

    /// The action in `policy/com.codevionix.devspro.policy`.
    const ACTION: &str = "com.codevionix.devspro.unlock";

    /// polkit runs here and knows DevsPro's unlock action, which only an
    /// installed package puts in place.
    pub fn available() -> bool {
        Command::new("pkaction")
            .args(["--action-id", ACTION])
            .output()
            .is_ok_and(|out| out.status.success())
    }

    pub fn verify(_app: &tauri::AppHandle, _message: &str) -> Result<(), String> {
        let out = Command::new("pkcheck")
            .args(["--action-id", ACTION, "--process", &this_process(), "--allow-user-interaction"])
            .output()
            .map_err(|e| format!("device authentication couldn't start: {e}"))?;
        match out.status.code() {
            Some(0) => Ok(()),
            code => Err(failure(code, &String::from_utf8_lossy(&out.stderr))),
        }
    }

    /// `pid,start-time,uid`, the form polkit trusts: a bare pid could be
    /// reused by another process between asking and checking.
    fn this_process() -> String {
        let pid = std::process::id();
        let start = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|stat| start_time(&stat))
            .unwrap_or_default();
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        format!("{pid},{start},{uid}")
    }

    /// Field 22 of /proc/<pid>/stat. The command name in field 2 is in
    /// parentheses and may hold spaces, so counting starts after its ')'.
    pub(super) fn start_time(stat: &str) -> Option<u64> {
        let after_name = &stat[stat.rfind(')')? + 1..];
        after_name.split_whitespace().nth(19)?.parse().ok()
    }

    /// pkcheck's exit codes, in the user's terms. With no authentication agent
    /// running (no desktop session) it also exits 2, the code for a dismissed
    /// dialog, so what it printed is looked at first.
    pub(super) fn failure(code: Option<i32>, stderr: &str) -> String {
        if stderr.contains("no agent") || stderr.contains("No authentication agent") {
            return "No authentication dialog is available in this session; use the password".to_string();
        }
        match code {
            Some(2) => "Device authentication was cancelled".to_string(),
            Some(1) => "Device authentication didn't confirm it's you".to_string(),
            _ => format!("Device authentication failed: {}", stderr.trim()),
        }
    }
}

/// macOS: LocalAuthentication's "device owner" policy — Touch ID where the Mac
/// has it (or a paired Apple Watch), the login password otherwise. The system
/// draws its own sheet ("DevsPro is trying to unlock DevsPro") and answers on a
/// queue of its own; the command thread waits for that answer. No entitlement is
/// needed for this policy, so an ad-hoc signed build can use it.
#[cfg(target_os = "macos")]
mod platform {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LAContext, LAError, LAPolicy};
    use std::sync::mpsc;
    use std::time::Duration;

    pub const KIND: &str = "system";

    pub fn available() -> bool {
        // SAFETY: a fresh context, used only on this thread.
        let context = unsafe { LAContext::new() };
        unsafe { context.canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthentication) }.is_ok()
    }

    pub fn verify(_app: &tauri::AppHandle, _message: &str) -> Result<(), String> {
        // SAFETY: the context outlives the evaluation: this waits for the reply
        // (or gives up and invalidates it) before dropping it.
        let context = unsafe { LAContext::new() };
        let (tx, rx) = mpsc::channel::<Result<(), isize>>();
        let reply = RcBlock::new(move |success: Bool, error: *mut NSError| {
            let outcome = if success.as_bool() {
                Ok(())
            } else {
                // SAFETY: LocalAuthentication passes a valid NSError or nil.
                Err(unsafe { error.as_ref() }.map(|e| e.code()).unwrap_or(0))
            };
            let _ = tx.send(outcome);
        });
        // macOS words it "DevsPro is trying to <reason>".
        let reason = NSString::from_str("unlock DevsPro");
        unsafe {
            context.evaluatePolicy_localizedReason_reply(LAPolicy::DeviceOwnerAuthentication, &reason, &reply)
        };
        let outcome = rx.recv_timeout(Duration::from_secs(300));
        if outcome.is_err() {
            unsafe { context.invalidate() };
        }
        match outcome {
            Ok(Ok(())) => Ok(()),
            Ok(Err(code)) => Err(describe(LAError(code))),
            Err(_) => Err("Device authentication timed out; use the password".to_string()),
        }
    }

    fn describe(error: LAError) -> String {
        match error {
            LAError::UserCancel | LAError::SystemCancel | LAError::AppCancel => {
                "Device authentication was cancelled".to_string()
            }
            LAError::PasscodeNotSet => {
                "This Mac has no login password, so it can't confirm it's you (System Settings → Users & Groups)".to_string()
            }
            LAError::BiometryLockout => "Touch ID is locked after too many tries; use the password".to_string(),
            _ => "The Mac didn't confirm it's you".to_string(),
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    pub const KIND: &str = "system";

    pub fn available() -> bool {
        false
    }

    pub fn verify(_app: &tauri::AppHandle, _message: &str) -> Result<(), String> {
        Err("device authentication isn't available on this system".to_string())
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

    #[cfg(target_os = "linux")]
    #[test]
    fn the_start_time_is_read_past_a_command_name_with_spaces() {
        let stat = "4242 (dev spro) S 1 4242 4242 0 -1 4194560 100 0 0 0 5 3 0 0 20 0 9 0 777123 123456 789";
        assert_eq!(platform::start_time(stat), Some(777123));
        assert_eq!(platform::start_time("garbage"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pkcheck_outcomes_are_said_plainly() {
        assert_eq!(platform::failure(Some(2), ""), "Device authentication was cancelled");
        assert_eq!(platform::failure(Some(1), "Not authorized."), "Device authentication didn't confirm it's you");
        // What polkit 0.105 prints, with exit 2, when no agent is running.
        assert!(
            platform::failure(Some(2), "Authorization requires authentication but no agent is available.")
                .starts_with("No authentication dialog"),
        );
    }

    #[test]
    fn a_missing_profile_is_refused() {
        let conn = db();
        assert!(profile(&conn, "nope").is_err());
    }
}
