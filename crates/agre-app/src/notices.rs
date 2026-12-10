//! Which session changes deserve a notification: one starting to wait for you, or one finishing
//! its turn. The first look only records state, so opening the app doesn't replay the past.

use std::collections::HashMap;

use agre_core::{Session, SessionState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Session key; also the notification id, so a newer notice replaces an older one.
    pub key: String,
    pub title: String,
    pub body: String,
}

#[derive(Default)]
pub struct Tracker {
    seen: Option<HashMap<String, SessionState>>,
}

const BODY_CHARS: usize = 180;

impl Tracker {
    pub fn update(&mut self, sessions: &[Session]) -> Vec<Notice> {
        let now: HashMap<String, SessionState> = sessions.iter().map(|s| (s.key(), s.state)).collect();
        let Some(seen) = self.seen.replace(now) else {
            return Vec::new();
        };
        sessions
            .iter()
            .filter_map(|session| {
                let before = seen.get(&session.key()).copied();
                let project = session.project();
                let (title, body) = match (before, session.state) {
                    (Some(SessionState::Waiting), SessionState::Waiting) => return None,
                    (_, SessionState::Waiting) => (
                        format!("{project} needs you"),
                        match session.current_tool.as_deref() {
                            Some(tool) => format!("{tool} is waiting for you"),
                            None => "Waiting for your answer".to_owned(),
                        },
                    ),
                    (Some(SessionState::Running | SessionState::Waiting), SessionState::Idle) => (
                        format!("{project} finished"),
                        session.last_message.as_deref().map(shorten).unwrap_or_else(|| "Ready for the next prompt".to_owned()),
                    ),
                    _ => return None,
                };
                Some(Notice { key: session.key(), title, body })
            })
            .collect()
    }
}

fn shorten(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= BODY_CHARS {
        line
    } else {
        format!("{}…", line.chars().take(BODY_CHARS).collect::<String>().trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agre_core::{HookEvent, Tool};

    fn session(id: &str, state: SessionState) -> Session {
        let event = HookEvent::from_payload(Tool::Claude, serde_json::json!({"hook_event_name": "SessionStart", "session_id": id, "cwd": "/p/todo-api"}));
        Session { state, last_message: Some("Done.".into()), ..Session::new(&event).unwrap() }
    }

    #[test]
    fn notifies_on_waiting_and_finishing_only() {
        let mut tracker = Tracker::default();
        assert!(tracker.update(&[session("a", SessionState::Waiting)]).is_empty(), "first look is silent");
        assert!(tracker.update(&[session("a", SessionState::Waiting)]).is_empty(), "still waiting");
        let titles = |notices: Vec<Notice>| notices.into_iter().map(|n| n.title).collect::<Vec<_>>();
        assert_eq!(
            titles(tracker.update(&[session("a", SessionState::Idle), session("b", SessionState::Waiting)])),
            ["todo-api finished", "todo-api needs you"]
        );
        assert!(tracker.update(&[session("a", SessionState::Running), session("b", SessionState::Ended)]).is_empty());
        assert!(tracker.update(&[session("c", SessionState::Idle)]).is_empty(), "a new idle session did not finish anything");
    }

    #[test]
    fn shortens_long_messages() {
        assert_eq!(shorten("a\n  b"), "a b");
        assert!(shorten(&"x".repeat(500)).ends_with('…'));
    }
}
