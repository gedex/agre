//! M0 probes: canned hook responses that check what each agent does with them. No probe file means
//! the hook only logs. See `docs/m0.md`.

use std::time::Duration;

use agre_core::{HookEvent, paths};
use serde::Deserialize;
use serde_json::{Map, Value, json};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Probe {
    /// How to answer `PermissionRequest`.
    pub permission: Option<Permission>,
    /// Seconds to sleep for `permission = "wait"`.
    pub wait_secs: u64,
    /// Answer `AskUserQuestion` with each question's first option, from this hook event.
    pub answer_questions: Option<AnswerVia>,
    /// Continue a stopping session with this text as the next instruction (once per stop).
    pub stop_reply: Option<String>,
    /// Halt the agent (`continue: false`) from this tool event.
    pub halt: Option<HaltAt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HaltAt {
    PreToolUse,
    PostToolUse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Allow,
    Deny,
    Wait,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerVia {
    PreToolUse,
    PermissionRequest,
}

impl Probe {
    pub fn load() -> Self {
        std::fs::read_to_string(paths::probe_config())
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn respond(&self, event: &HookEvent) -> Option<Value> {
        let asking = event.tool_name.as_deref() == Some("AskUserQuestion");
        let halt = json!({"continue": false, "stopReason": "Stopped from agre."});
        match event.event.as_str() {
            "PreToolUse" if self.halt == Some(HaltAt::PreToolUse) => {
                let mut out = halt;
                out["hookSpecificOutput"] = json!({
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": "Stopped from agre.",
                });
                Some(out)
            }
            "PostToolUse" if self.halt == Some(HaltAt::PostToolUse) => Some(halt),
            "PreToolUse" if asking && self.answer_questions == Some(AnswerVia::PreToolUse) => {
                let input = with_first_answers(event.tool_input()?)?;
                Some(json!({"hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "allow",
                    "updatedInput": input,
                }}))
            }
            "PermissionRequest" if asking && self.answer_questions == Some(AnswerVia::PermissionRequest) => {
                let input = with_first_answers(event.tool_input()?)?;
                Some(permission_decision(json!({"behavior": "allow", "updatedInput": input})))
            }
            "PermissionRequest" => match self.permission? {
                Permission::Allow => Some(permission_decision(json!({"behavior": "allow"}))),
                Permission::Deny => Some(permission_decision(
                    json!({"behavior": "deny", "message": "Denied by agre probe."}),
                )),
                Permission::Wait => {
                    std::thread::sleep(Duration::from_secs(self.wait_secs));
                    None
                }
            },
            "Stop" if !event.stop_hook_active() => {
                let reply = self.stop_reply.as_ref()?;
                Some(json!({"decision": "block", "reason": reply}))
            }
            _ => None,
        }
    }
}

fn permission_decision(decision: Value) -> Value {
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

/// Copy of an `AskUserQuestion` input with `answers` mapping each question to its first option.
fn with_first_answers(input: &Value) -> Option<Value> {
    let mut answers = Map::new();
    for question in input.get("questions")?.as_array()? {
        let text = question.get("question")?.as_str()?;
        let label = question.get("options")?.get(0)?.get("label")?.as_str()?;
        answers.insert(text.to_owned(), Value::String(label.to_owned()));
    }
    let mut updated = input.clone();
    updated.as_object_mut()?.insert("answers".to_owned(), Value::Object(answers));
    Some(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agre_core::Tool;

    fn event(payload: Value) -> HookEvent {
        HookEvent::from_payload(Tool::Claude, payload)
    }

    fn ask() -> Value {
        json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": {
            "questions": [{"question": "Which db?", "options": [{"label": "sqlite"}, {"label": "pg"}]}]
        }})
    }

    #[test]
    fn no_probe_means_no_output() {
        let probe = Probe::default();
        for payload in [ask(), json!({"hook_event_name": "PermissionRequest"}), json!({"hook_event_name": "Stop"})] {
            assert_eq!(probe.respond(&event(payload)), None);
        }
    }

    #[test]
    fn answers_questions_only_from_the_chosen_event() {
        let probe = Probe { answer_questions: Some(AnswerVia::PreToolUse), ..Default::default() };
        let out = probe.respond(&event(ask())).unwrap();
        assert_eq!(out["hookSpecificOutput"]["updatedInput"]["answers"]["Which db?"], "sqlite");

        let mut via_permission = ask();
        via_permission["hook_event_name"] = json!("PermissionRequest");
        assert_eq!(probe.respond(&event(via_permission)), None);
    }

    #[test]
    fn permission_decisions() {
        let request = json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash"});
        for (permission, expected) in [(Permission::Allow, Some("allow")), (Permission::Deny, Some("deny")), (Permission::Wait, None)] {
            let probe = Probe { permission: Some(permission), ..Default::default() };
            let out = probe.respond(&event(request.clone()));
            let behavior = out.as_ref().map(|o| o["hookSpecificOutput"]["decision"]["behavior"].as_str().unwrap());
            assert_eq!(behavior, expected, "{permission:?}");
        }
    }

    #[test]
    fn stop_reply_fires_once() {
        let probe = Probe { stop_reply: Some("keep going".into()), ..Default::default() };
        let out = probe.respond(&event(json!({"hook_event_name": "Stop"}))).unwrap();
        assert_eq!(out, json!({"decision": "block", "reason": "keep going"}));
        assert_eq!(probe.respond(&event(json!({"hook_event_name": "Stop", "stop_hook_active": true}))), None);
    }
}
