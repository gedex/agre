//! Agents started with `agre run`: which are connected, and which session each one is showing.
//! A run outlives its sessions (`/clear` starts a new one in the same process), so only the run's
//! latest session can take a prompt or an interrupt.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use agre_core::Session;
use agre_core::api::RunMessage;
use tokio::sync::mpsc;

#[derive(Default)]
pub struct Runs {
    /// Run id to its live connection, tagged so a stale disconnect cannot drop a newer one.
    connections: Mutex<HashMap<String, (u64, mpsc::UnboundedSender<RunMessage>)>>,
    /// Run id to the key of its latest session.
    latest: Mutex<HashMap<String, String>>,
    next: AtomicU64,
}

impl Runs {
    /// Learns each run's latest session from sessions sorted newest first.
    pub fn seed(&self, sessions: &[Session]) {
        let mut latest = self.latest.lock().expect("runs mutex poisoned");
        for session in sessions {
            if let Some(run) = &session.run_id {
                latest.entry(run.clone()).or_insert_with(|| session.key());
            }
        }
    }

    pub fn connect(&self, run_id: &str) -> (u64, mpsc::UnboundedReceiver<RunMessage>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        let tag = self.next.fetch_add(1, Ordering::SeqCst);
        self.connections.lock().expect("runs mutex poisoned").insert(run_id.to_owned(), (tag, sender));
        (tag, receiver)
    }

    pub fn disconnect(&self, run_id: &str, tag: u64) {
        let mut connections = self.connections.lock().expect("runs mutex poisoned");
        if connections.get(run_id).is_some_and(|(current, _)| *current == tag) {
            connections.remove(run_id);
        }
    }

    /// Records that `key` is now the run's session; returns the session it replaced.
    pub fn note(&self, run_id: &str, key: &str) -> Option<String> {
        let previous = self.latest.lock().expect("runs mutex poisoned").insert(run_id.to_owned(), key.to_owned());
        previous.filter(|p| p != key)
    }

    pub fn latest(&self, run_id: &str) -> Option<String> {
        self.latest.lock().expect("runs mutex poisoned").get(run_id).cloned()
    }

    pub fn is_attached(&self, session: &Session) -> bool {
        let Some(run) = &session.run_id else { return false };
        self.connections.lock().expect("runs mutex poisoned").contains_key(run)
            && self.latest(run).as_deref() == Some(session.key().as_str())
    }

    /// Sends to the session's run; false when it cannot take input.
    pub fn send(&self, session: &Session, message: RunMessage) -> bool {
        if !self.is_attached(session) {
            return false;
        }
        let run = session.run_id.as_deref().unwrap_or_default();
        self.connections.lock().expect("runs mutex poisoned").get(run).is_some_and(|(_, s)| s.send(message).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agre_core::{HookEvent, Tool};
    use serde_json::json;

    fn session(id: &str, run: Option<&str>) -> Session {
        let mut raw = json!({"hook_event_name": "SessionStart", "session_id": id});
        if let Some(run) = run {
            raw["agre_run"] = json!(run);
        }
        let event = HookEvent::from_payload(Tool::Claude, raw);
        let mut session = Session::new(&event).unwrap();
        session.apply(&event);
        session
    }

    #[test]
    fn only_the_runs_latest_session_is_attached_while_connected() {
        let runs = Runs::default();
        let (old, new, plain) = (session("a", Some("r1")), session("b", Some("r1")), session("c", None));
        runs.seed(&[new.clone(), old.clone()]);
        assert!(!runs.is_attached(&new), "not connected yet");

        let (tag, mut receiver) = runs.connect("r1");
        assert!(runs.is_attached(&new));
        assert!(!runs.is_attached(&old) && !runs.is_attached(&plain));
        assert!(runs.send(&new, RunMessage::Interrupt));
        assert!(!runs.send(&old, RunMessage::Interrupt));
        assert_eq!(receiver.try_recv().unwrap(), RunMessage::Interrupt);

        assert_eq!(runs.note("r1", &old.key()), Some(new.key()));
        assert!(runs.is_attached(&old) && !runs.is_attached(&new));

        let (newer, _receiver) = runs.connect("r1");
        runs.disconnect("r1", tag);
        assert!(runs.is_attached(&old), "a stale disconnect keeps the newer connection");
        runs.disconnect("r1", newer);
        assert!(!runs.is_attached(&old));
    }
}
