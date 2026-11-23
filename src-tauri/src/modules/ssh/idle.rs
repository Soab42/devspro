//! Disconnecting remote sessions nobody has used for a while.
//!
//! Off unless the user picks a limit (Settings → Remote sessions). Activity is
//! anything that crosses the session: for an SSH terminal, input and output
//! both (a `tail -f` or a running build counts as in use); for SFTP, every
//! call made on it — the connection-health keepalives don't count. Timers run
//! here, in the backend, so they keep running while the page that shows a
//! session is closed or the window is hidden.
//!
//! A minute before a session goes, the frontend is warned (with Stay
//! connected, which is `remote_keep_alive`). When it goes, an SSH terminal's
//! process is ended and `remote:idle-closed` says why; an SFTP connection is
//! marked lost the same way a dead one is (`sftp:dropped`), so its tab offers
//! Reconnect.

use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

use super::SshState;

/// Minutes; absent, empty or 0 is Never.
pub const IDLE_KEY: &str = "ssh.idle_timeout_minutes";
pub const WARNING_EVENT: &str = "remote:idle-warning";
pub const CLOSED_EVENT: &str = "remote:idle-closed";

const CHECK_EVERY: Duration = Duration::from_secs(15);
const WARN_BEFORE: Duration = Duration::from_secs(60);

/// When a session was last used, shared between whoever uses it and the
/// reaper.
#[derive(Debug)]
pub struct Activity(Mutex<Instant>);

impl Activity {
    pub fn new() -> Arc<Self> {
        Arc::new(Activity(Mutex::new(Instant::now())))
    }
    pub fn touch(&self) {
        if let Ok(mut t) = self.0.lock() {
            *t = Instant::now();
        }
    }
    pub fn idle_for(&self) -> Duration {
        self.0.lock().map(|t| t.elapsed()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Fresh,
    /// Within a minute of the limit: say so.
    Warn,
    Close,
}

/// Where a session stands, `idle` into a `limit`.
pub fn phase(idle: Duration, limit: Duration) -> Phase {
    if idle >= limit {
        Phase::Close
    } else if idle + WARN_BEFORE >= limit {
        Phase::Warn
    } else {
        Phase::Fresh
    }
}

/// The saved limit, or None for Never.
pub fn parse_limit(raw: Option<&str>) -> Option<Duration> {
    let minutes: u64 = raw?.trim().parse().ok()?;
    (minutes > 0).then(|| Duration::from_secs(minutes * 60))
}

/// "30 minutes", "1 hour", "2 hours".
pub fn describe(limit: Duration) -> String {
    let minutes = limit.as_secs() / 60;
    match minutes {
        m if m % 60 == 0 && m >= 60 => {
            let h = m / 60;
            format!("{h} hour{}", if h == 1 { "" } else { "s" })
        }
        m => format!("{m} minute{}", if m == 1 { "" } else { "s" }),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IdleSession {
    pub id: String,
    /// `ssh` (a terminal) or `sftp`.
    pub kind: &'static str,
    /// The host's name, for the message.
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdleWarning {
    pub sessions: Vec<IdleSession>,
    pub seconds: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdleClosed {
    pub id: String,
    pub kind: &'static str,
    pub reason: String,
}

/// Starts the reaper. One thread for the whole app; it reads the setting on
/// every round, so a change applies within `CHECK_EVERY`.
pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        // Sessions already warned, so the warning goes once per idle spell.
        let mut warned: Vec<String> = Vec::new();
        loop {
            std::thread::sleep(CHECK_EVERY);
            let limit = {
                let db = app.state::<crate::db::Db>();
                let Ok(conn) = db.0.lock() else { continue };
                parse_limit(crate::modules::settings::get(&conn, IDLE_KEY).as_deref())
            };
            let Some(limit) = limit else {
                warned.clear();
                continue;
            };
            let state = app.state::<SshState>();
            let mut warn = Vec::new();
            let mut close = Vec::new();
            // An agent's SFTP sessions aren't the user's to keep or lose:
            // they time out on their own (see `mcp::tools::sftp`).
            let sessions = super::pty::remote_activity(&state)
                .into_iter()
                .chain(super::sftp::activity(&state))
                .filter(|(session, _)| !crate::modules::mcp::is_agent_sftp_session(&session.id));
            for (session, idle) in sessions {
                match phase(idle, limit) {
                    Phase::Fresh => warned.retain(|id| id != &session.id),
                    Phase::Warn if !warned.contains(&session.id) => {
                        warned.push(session.id.clone());
                        warn.push(session);
                    }
                    Phase::Warn => {}
                    Phase::Close => close.push(session),
                }
            }
            if !warn.is_empty() {
                let seconds = WARN_BEFORE.as_secs();
                let _ = app.emit(WARNING_EVENT, IdleWarning { sessions: warn, seconds });
            }
            let reason = format!("Disconnected after {} without use.", describe(limit));
            for session in close {
                warned.retain(|id| id != &session.id);
                match session.kind {
                    "ssh" => super::pty::end_idle(&state, &session.id),
                    _ => super::sftp::end_idle(&app, &state, &session.id, &reason),
                }
                let _ = app.emit(CLOSED_EVENT, IdleClosed { id: session.id, kind: session.kind, reason: reason.clone() });
            }
        }
    });
}

/// Stay connected: the named sessions count as just used.
#[tauri::command(async)]
pub fn remote_keep_alive(state: State<SshState>, ids: Vec<String>) {
    let ids: Vec<String> = ids.into_iter().filter(|id| !crate::modules::mcp::is_agent_sftp_session(id)).collect();
    super::pty::touch(&state, &ids);
    super::sftp::touch(&state, &ids);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn phases_warn_a_minute_ahead_then_close() {
        let limit = 30 * MIN;
        assert_eq!(phase(Duration::ZERO, limit), Phase::Fresh);
        assert_eq!(phase(28 * MIN, limit), Phase::Fresh);
        assert_eq!(phase(29 * MIN, limit), Phase::Warn);
        assert_eq!(phase(29 * MIN + Duration::from_secs(59), limit), Phase::Warn);
        assert_eq!(phase(30 * MIN, limit), Phase::Close);
        assert_eq!(phase(45 * MIN, limit), Phase::Close);
    }

    #[test]
    fn the_setting_reads_as_never_unless_it_is_a_positive_number() {
        assert_eq!(parse_limit(None), None);
        assert_eq!(parse_limit(Some("")), None);
        assert_eq!(parse_limit(Some("0")), None);
        assert_eq!(parse_limit(Some("never")), None);
        assert_eq!(parse_limit(Some(" 15 ")), Some(15 * MIN));
    }

    #[test]
    fn limits_read_naturally() {
        assert_eq!(describe(MIN), "1 minute");
        assert_eq!(describe(15 * MIN), "15 minutes");
        assert_eq!(describe(60 * MIN), "1 hour");
        assert_eq!(describe(120 * MIN), "2 hours");
        assert_eq!(describe(90 * MIN), "90 minutes");
    }

    #[test]
    fn activity_resets_on_touch() {
        let a = Activity::new();
        std::thread::sleep(Duration::from_millis(20));
        assert!(a.idle_for() >= Duration::from_millis(20));
        a.touch();
        assert!(a.idle_for() < Duration::from_millis(20));
    }
}
