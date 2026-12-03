//! Session state derived from hook events, shared by the daemon and the UI.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{HookEvent, Tool};

const MAX_TEXT: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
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
            SessionState::Starting => "starting",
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
            state: SessionState::Starting,
            current_tool: None,
            last_prompt: None,
            last_message: None,
            started_ms: event.ts_ms,
            updated_ms: event.ts_ms,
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
        let text = |key: &str| event.raw.get(key).and_then(Value::as_str).map(clip);
        match event.event.as_str() {
            "SessionStart" => self.state = SessionState::Starting,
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
            "Notification" => match text("notification_type").as_deref() {
                Some("permission_prompt" | "elicitation_dialog" | "agent_needs_input") => {
                    self.state = SessionState::Waiting
                }
                Some("idle_prompt") => self.state = SessionState::Idle,
                _ => {}
            },
            "Stop" => {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedKind {
    Prompt,
    Tool,
    Permission,
    Message,
    Lifecycle,
}

/// One line in a session's activity feed. `text` is plain text and must be rendered as such.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedItem {
    pub ts_ms: u64,
    pub kind: FeedKind,
    pub text: String,
}

impl FeedItem {
    pub fn from_event(event: &HookEvent) -> Option<Self> {
        let raw = &event.raw;
        let tool_line = || {
            let name = event.tool_name.as_deref().unwrap_or("tool");
            match event.tool_input().and_then(summarize_input) {
                Some(detail) => format!("{name}: {detail}"),
                None => name.to_owned(),
            }
        };
        let (kind, text) = match event.event.as_str() {
            "UserPromptSubmit" => (FeedKind::Prompt, raw.get("prompt")?.as_str()?.to_owned()),
            "PreToolUse" => (FeedKind::Tool, tool_line()),
            "PermissionRequest" => (FeedKind::Permission, format!("Asks permission: {}", tool_line())),
            "Stop" => (FeedKind::Message, raw.get("last_assistant_message")?.as_str()?.to_owned()),
            "SessionStart" => (FeedKind::Lifecycle, "Session started".to_owned()),
            "SessionEnd" => (FeedKind::Lifecycle, "Session ended".to_owned()),
            _ => return None,
        };
        Some(Self { ts_ms: event.ts_ms, kind, text: clip(&text) })
    }
}

/// The most telling field of a tool call's input, e.g. the shell command or the file path.
fn summarize_input(input: &Value) -> Option<String> {
    for key in ["command", "cmd", "file_path", "path", "pattern", "url", "query", "description"] {
        match input.get(key) {
            Some(Value::String(s)) => return Some(clip(s)),
            Some(Value::Array(parts)) => {
                let joined: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
                return Some(clip(&joined.join(" ")));
            }
            _ => {}
        }
    }
    None
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// Messages from the daemon to UI clients over the WebSocket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Snapshot { sessions: Vec<Session> },
    Session { session: Session },
    Feed { key: String, item: FeedItem },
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

    #[test]
    fn feed_items() {
        let cases = [
            (json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "ls -la"}}), Some((FeedKind::Tool, "Bash: ls -la"))),
            (json!({"hook_event_name": "PreToolUse", "tool_name": "shell", "tool_input": {"command": ["git", "status"]}}), Some((FeedKind::Tool, "shell: git status"))),
            (json!({"hook_event_name": "PermissionRequest", "tool_name": "Edit", "tool_input": {"file_path": "a.rs"}}), Some((FeedKind::Permission, "Asks permission: Edit: a.rs"))),
            (json!({"hook_event_name": "Stop"}), None),
            (json!({"hook_event_name": "PostToolUse", "tool_name": "Bash"}), None),
        ];
        for (payload, expected) in cases {
            let item = FeedItem::from_event(&ev(payload));
            assert_eq!(item.as_ref().map(|i| (i.kind, i.text.as_str())), expected);
        }
    }

    #[test]
    fn clips_long_text_on_a_char_boundary() {
        let long = "é".repeat(MAX_TEXT + 5);
        let clipped = clip(&long);
        assert_eq!(clipped.chars().count(), MAX_TEXT + 1);
        assert!(clipped.ends_with('…'));
    }
}
