use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Tool;

/// One hook invocation, with the fields every agent shares lifted out of the raw payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookEvent {
    pub ts_ms: u64,
    pub tool: Tool,
    pub event: String,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub tool_name: Option<String>,
    pub raw: Value,
}

impl HookEvent {
    pub fn from_payload(tool: Tool, raw: Value) -> Self {
        let field = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            ts_ms: now_ms(),
            tool,
            event: field("hook_event_name").unwrap_or_else(|| "unknown".to_owned()),
            session_id: field("session_id"),
            cwd: field("cwd"),
            tool_name: field("tool_name"),
            raw,
        }
    }

    pub fn tool_input(&self) -> Option<&Value> {
        self.raw.get("tool_input")
    }

    /// The `agre run` this event came from, added by `agre hook`.
    pub fn run_id(&self) -> Option<&str> {
        self.raw.get(RUN_FIELD).and_then(Value::as_str)
    }

    pub fn stop_hook_active(&self) -> bool {
        self.raw.get("stop_hook_active").and_then(Value::as_bool).unwrap_or(false)
    }
}

/// Payload field `agre hook` adds for sessions started with `agre run`.
pub const RUN_FIELD: &str = "agre_run";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lifts_shared_fields() {
        let ev = HookEvent::from_payload(
            Tool::Claude,
            json!({"hook_event_name": "PreToolUse", "session_id": "s1", "cwd": "/x", "tool_name": "Bash"}),
        );
        assert_eq!(ev.event, "PreToolUse");
        assert_eq!(ev.session_id.as_deref(), Some("s1"));
        assert_eq!(ev.tool_name.as_deref(), Some("Bash"));
        assert!(!ev.stop_hook_active());
    }

    #[test]
    fn tolerates_missing_fields() {
        let ev = HookEvent::from_payload(Tool::Codex, json!({}));
        assert_eq!(ev.event, "unknown");
        assert!(ev.session_id.is_none());
    }
}
