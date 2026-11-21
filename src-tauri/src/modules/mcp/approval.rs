//! Asking the user before a destructive, command-running or administrator
//! tool runs. The call waits on its blocking thread until the user answers in
//! DevsPro's window or `TIMEOUT` passes (which counts as "deny").
//!
//! Answers are only taken while DevsPro is unlocked: when the lock screen is
//! up, it says an agent is waiting and the user unlocks (password or device
//! authentication) to see what is being asked — so an approval always needs
//! the same proof as using the app, and nothing about the request (its
//! arguments may hold secrets) shows on the lock screen.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::mpsc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

pub const TIMEOUT: Duration = Duration::from_secs(120);

/// Sent whenever the list of waiting requests changes.
pub const CHANGED_EVENT: &str = "mcp://approvals-changed";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub id: String,
    pub client_id: String,
    pub client_name: String,
    pub tool: String,
    pub title: String,
    pub description: String,
    pub module: String,
    pub tier: super::registry::Tier,
    /// With credential-looking fields replaced (see `audit::redact`).
    pub arguments: Value,
    /// RFC 3339; the request is denied at this moment if unanswered.
    pub expires_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    AllowOnce,
    /// Allow, and stop asking about this tool for this agent.
    AlwaysAllow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Allowed,
    AlwaysAllowed,
    Denied,
    TimedOut,
}

struct Pending {
    request: ApprovalRequest,
    reply: mpsc::Sender<Answer>,
}

#[derive(Default)]
pub struct Approvals {
    pending: Mutex<Vec<Pending>>,
}

impl Approvals {
    pub fn list(&self) -> Vec<ApprovalRequest> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|p| p.request.clone()).collect()
    }

    pub fn count(&self) -> usize {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Delivers the user's answer. Err when the request is gone (answered
    /// elsewhere, or it timed out).
    pub fn answer(&self, id: &str, answer: Answer) -> Result<(), String> {
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = pending.iter().find(|p| p.request.id == id).ok_or("that request is no longer waiting")?;
        entry.reply.send(answer).map_err(|_| "that request is no longer waiting".to_string())
    }

    /// Adds `request`, waits for an answer (or `timeout`), and removes it.
    /// `on_change` runs after each change to the list.
    pub fn ask(&self, request: ApprovalRequest, timeout: Duration, on_change: impl Fn()) -> Outcome {
        let id = request.id.clone();
        let (reply, answers) = mpsc::channel();
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).push(Pending { request, reply });
        on_change();
        let outcome = match answers.recv_timeout(timeout) {
            Ok(Answer::AllowOnce) => Outcome::Allowed,
            Ok(Answer::AlwaysAllow) => Outcome::AlwaysAllowed,
            Ok(Answer::Deny) => Outcome::Denied,
            Err(_) => Outcome::TimedOut,
        };
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).retain(|p| p.request.id != id);
        on_change();
        outcome
    }
}

pub fn emit_changed(app: &AppHandle) {
    let _ = app.emit(CHANGED_EVENT, ());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn request(id: &str) -> ApprovalRequest {
        ApprovalRequest {
            id: id.into(),
            client_id: "codex".into(),
            client_name: "Codex".into(),
            tool: "workers_delete".into(),
            title: "Delete a worker".into(),
            description: String::new(),
            module: "workers".into(),
            tier: super::super::registry::Tier::Destructive,
            arguments: Value::Null,
            expires_at: String::new(),
        }
    }

    /// Waits on another thread, as a tool call does, until the request shows.
    fn ask_in_background(approvals: &Arc<Approvals>, id: &'static str, timeout: Duration) -> std::thread::JoinHandle<Outcome> {
        let waiting = approvals.clone();
        let handle = std::thread::spawn(move || waiting.ask(request(id), timeout, || {}));
        while approvals.count() == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        handle
    }

    #[test]
    fn each_answer_maps_to_its_outcome_and_the_request_goes_away() {
        for (answer, outcome) in [
            (Answer::AllowOnce, Outcome::Allowed),
            (Answer::AlwaysAllow, Outcome::AlwaysAllowed),
            (Answer::Deny, Outcome::Denied),
        ] {
            let approvals = Arc::new(Approvals::default());
            let waiting = ask_in_background(&approvals, "r1", Duration::from_secs(10));
            assert_eq!(approvals.list()[0].tool, "workers_delete");
            approvals.answer("r1", answer).unwrap();
            assert_eq!(waiting.join().unwrap(), outcome);
            assert_eq!(approvals.count(), 0);
        }
    }

    #[test]
    fn no_answer_times_out_and_late_answers_are_refused() {
        let approvals = Arc::new(Approvals::default());
        let waiting = ask_in_background(&approvals, "r2", Duration::from_millis(50));
        assert_eq!(waiting.join().unwrap(), Outcome::TimedOut);
        assert!(approvals.answer("r2", Answer::AllowOnce).is_err());
    }
}
