//! Session state derived from hook events, shared by the daemon and the UI.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::feed::{FeedItem, clip};
use crate::{HookEvent, Tool};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Running,
    /// Blocked on the user: a permission prompt or a question.
    Waiting,
    /// Finished its turn; ready for the next prompt.
    Idle,
    Ended,
}

impl SessionState {
    pub fn label(self) -> &'static str {
        match self {
            SessionState::Running => "running",
            SessionState::Waiting => "needs you",
            SessionState::Idle => "idle",
            SessionState::Ended => "ended",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub tool: Tool,
    pub id: String,
    pub cwd: Option<String>,
    pub state: SessionState,
    pub current_tool: Option<String>,
    pub last_prompt: Option<String>,
    pub last_message: Option<String>,
    pub started_ms: u64,
    pub updated_ms: u64,
    /// Claude Code's transcript file, watched for recaps.
    #[serde(default)]
    pub transcript_path: Option<String>,
    /// Set when the agent was started with `agre run`.
    #[serde(default)]
    pub run_id: Option<String>,
    /// True while that `agre run` is connected and this is its current session: agre can type a
    /// prompt into it or interrupt it. Filled in by agred, never stored.
    #[serde(default)]
    pub attached: bool,
}

impl Session {
    pub fn key_for(tool: Tool, id: &str) -> String {
        format!("{tool}:{id}")
    }

    pub fn key(&self) -> String {
        Self::key_for(self.tool, &self.id)
    }

    pub fn new(event: &HookEvent) -> Option<Self> {
        Some(Self {
            tool: event.tool,
            id: event.session_id.clone()?,
            cwd: event.cwd.clone(),
            state: SessionState::Idle,
            current_tool: None,
            last_prompt: None,
            last_message: None,
            started_ms: event.ts_ms,
            updated_ms: event.ts_ms,
            transcript_path: None,
            run_id: None,
            attached: false,
        })
    }

    /// The project folder name, for display.
    pub fn project(&self) -> &str {
        let cwd = self.cwd.as_deref().unwrap_or("?");
        cwd.rsplit('/').find(|part| !part.is_empty()).unwrap_or(cwd)
    }

    pub fn apply(&mut self, event: &HookEvent) {
        self.updated_ms = event.ts_ms;
        if self.cwd.is_none() {
            self.cwd = event.cwd.clone();
        }
        if let Some(path) = event.raw.get("transcript_path").and_then(Value::as_str) {
            self.transcript_path = Some(path.to_owned());
        }
        if let Some(run) = event.run_id() {
            self.run_id = Some(run.to_owned());
        }
        let text = |key: &str| event.raw.get(key).and_then(Value::as_str).map(clip);
        match event.event.as_str() {
            // Started, resumed, cleared or compacted: waiting for the next prompt.
            "SessionStart" => self.state = SessionState::Idle,
            "UserPromptSubmit" => {
                self.state = SessionState::Running;
                self.last_prompt = text("prompt").or(self.last_prompt.take());
            }
            "PreToolUse" => {
                self.state = SessionState::Running;
                self.current_tool = event.tool_name.clone();
            }
            "PostToolUse" => {
                self.state = SessionState::Running;
                self.current_tool = None;
            }
            "PermissionRequest" => self.state = SessionState::Waiting,
            // agre's own events: a device answered a request.
            "AgreAllowed" => self.state = SessionState::Running,
            "PostToolUseFailure" | "PermissionDenied" | "AgreDenied" => {
                self.state = SessionState::Running;
                self.current_tool = None;
            }
            "Notification" => match text("notification_type").as_deref() {
                Some("permission_prompt" | "elicitation_dialog" | "agent_needs_input") => {
                    self.state = SessionState::Waiting
                }
                Some("idle_prompt") => self.state = SessionState::Idle,
                _ => {}
            },
            "AgreInterrupted" => {
                self.state = SessionState::Idle;
                self.current_tool = None;
            }
            "Stop" | "StopFailure" => {
                self.state = SessionState::Idle;
                self.current_tool = None;
                self.last_message = text("last_assistant_message").or(self.last_message.take());
            }
            "SessionEnd" => {
                self.state = SessionState::Ended;
                self.current_tool = None;
            }
            _ => {}
        }
    }
}

/// Messages from the daemon to UI clients over the WebSocket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Snapshot { sessions: Vec<Session> },
    Session { session: Session },
    /// A new or updated feed item; clients upsert by `item.id`.
    Feed { key: String, item: FeedItem },
    /// Sent when idle so clients can tell a quiet connection from a dead one.
    Heartbeat,
    /// Every request currently waiting for a person.
    Asks { asks: Vec<crate::Ask> },
    /// Whether agred holds requests for remote devices.
    Away { away: bool },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(payload: Value) -> HookEvent {
        let mut raw = json!({"session_id": "s1", "cwd": "/Users/me/code/shop/"});
        raw.as_object_mut().unwrap().extend(payload.as_object().unwrap().clone());
        HookEvent::from_payload(Tool::Claude, raw)
    }

    #[test]
    fn state_follows_events() {
        let mut s = Session::new(&ev(json!({"hook_event_name": "SessionStart"}))).unwrap();
        assert_eq!(s.project(), "shop");
        s.apply(&ev(json!({"hook_event_name": "SessionStart", "source": "compact"})));
        assert_eq!(s.state, SessionState::Idle);
        let steps = [
            (json!({"hook_event_name": "UserPromptSubmit", "prompt": "fix it"}), SessionState::Running),
            (json!({"hook_event_name": "PreToolUse", "tool_name": "Bash"}), SessionState::Running),
            (json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash"}), SessionState::Waiting),
            (json!({"hook_event_name": "PostToolUse", "tool_name": "Bash"}), SessionState::Running),
            (json!({"hook_event_name": "Notification", "notification_type": "permission_prompt"}), SessionState::Waiting),
            (json!({"hook_event_name": "Stop", "last_assistant_message": "done"}), SessionState::Idle),
            (json!({"hook_event_name": "Notification", "notification_type": "auth_success"}), SessionState::Idle),
            (json!({"hook_event_name": "SessionEnd"}), SessionState::Ended),
        ];
        for (payload, expected) in steps {
            let name = payload["hook_event_name"].clone();
            s.apply(&ev(payload));
            assert_eq!(s.state, expected, "after {name}");
        }
        assert_eq!(s.last_prompt.as_deref(), Some("fix it"));
        assert_eq!(s.last_message.as_deref(), Some("done"));
        assert_eq!(s.current_tool, None);
    }

    #[test]
    fn no_session_without_id() {
        assert!(Session::new(&HookEvent::from_payload(Tool::Codex, json!({}))).is_none());
    }
}
