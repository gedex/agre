//! Asks: moments where an agent waits for a person (a permission or a question), and how a
//! device's answer becomes that agent's hook output. Turn ends are not held: a hook's text never
//! counts as the user speaking, so a reply sent through one cannot approve anything.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::feed::{self, Question};
use crate::{HookEvent, Tool};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    Permission,
    Question,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub id: String,
    /// Session key, `tool:session_id`.
    pub key: String,
    pub kind: AskKind,
    pub title: String,
    pub detail: Option<String>,
    /// Permission choices, allow first and deny last.
    pub options: Vec<AskOption>,
    pub questions: Vec<Question>,
    /// Binds an answer to the exact request it was shown for.
    pub input_sha: String,
    pub created_ms: u64,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Answer {
    Option { id: String },
    Answers { answers: BTreeMap<String, String> },
    /// Stop waiting and let the agent carry on as if nobody was watching.
    Release,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnswerRequest {
    pub input_sha: String,
    pub answer: Answer,
}

/// What agred tells a waiting hook: `Held` first when a person will answer, then `Done`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HoldReply {
    Held,
    Done { output: Option<Value> },
}

pub const DENY_MESSAGE: &str = "Denied from agre.";

/// Events a person can answer from another device.
pub fn holdable(event: &HookEvent) -> bool {
    match event.event.as_str() {
        "PermissionRequest" => true,
        "PreToolUse" => event.tool == Tool::Claude && event.tool_name.as_deref() == Some("AskUserQuestion"),
        _ => false,
    }
}

/// The ask for a holdable event, without `id`, `key`, `input_sha` or times.
pub fn build(event: &HookEvent) -> Option<Ask> {
    let input = event.tool_input();
    let tool_name = event.tool_name.as_deref().unwrap_or("Tool");
    let mut ask = Ask {
        id: String::new(),
        key: String::new(),
        kind: AskKind::Permission,
        title: String::new(),
        detail: None,
        options: Vec::new(),
        questions: Vec::new(),
        input_sha: String::new(),
        created_ms: 0,
        expires_ms: 0,
    };
    match event.event.as_str() {
        "PermissionRequest" => {
            let (title, arg) = feed::tool_title(tool_name, input, event.cwd.as_deref());
            ask.kind = AskKind::Permission;
            ask.title = format!("{title} needs permission");
            ask.detail = arg;
            ask.options.push(AskOption { id: "allow".into(), label: "Allow".into() });
            if event.tool == Tool::Claude {
                for (i, suggestion) in suggestions(event).iter().enumerate() {
                    ask.options.push(AskOption { id: format!("suggestion-{i}"), label: suggestion_label(suggestion) });
                }
            }
            ask.options.push(AskOption { id: "deny".into(), label: "Deny".into() });
        }
        "PreToolUse" => {
            ask.kind = AskKind::Question;
            ask.title = "Question".into();
            ask.questions = feed::questions(input?)?;
            if ask.questions.is_empty() {
                return None;
            }
        }
        _ => return None,
    }
    Some(ask)
}

/// The hook output for an answer, or an error when the answer does not fit the event.
/// `Ok(None)` means no output: the agent continues as it would without agre.
pub fn output(event: &HookEvent, answer: &Answer) -> Result<Option<Value>, &'static str> {
    match (event.event.as_str(), answer) {
        (_, Answer::Release) => Ok(None),
        ("PermissionRequest", Answer::Option { id }) => {
            let decision = match id.as_str() {
                "allow" => json!({"behavior": "allow"}),
                "deny" => json!({"behavior": "deny", "message": DENY_MESSAGE}),
                other => {
                    let index: usize = other.strip_prefix("suggestion-").and_then(|i| i.parse().ok()).ok_or("unknown option")?;
                    let suggestion = suggestions(event).get(index).cloned().ok_or("unknown option")?;
                    json!({"behavior": "allow", "updatedPermissions": [suggestion]})
                }
            };
            Ok(Some(json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})))
        }
        ("PreToolUse", Answer::Answers { answers }) => {
            let input = event.tool_input().ok_or("no question")?;
            let questions = feed::questions(input).ok_or("no question")?;
            if questions.iter().any(|q| answers.get(&q.question).is_none_or(|a| a.trim().is_empty())) {
                return Err("every question needs an answer");
            }
            let mut updated = input.clone();
            updated["answers"] = serde_json::to_value(answers).map_err(|_| "bad answers")?;
            Ok(Some(json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "allow",
                "updatedInput": updated,
            }})))
        }
        _ => Err("answer does not fit this request"),
    }
}

/// True when the answer turns a permission request down.
pub fn is_denial(answer: &Answer) -> bool {
    matches!(answer, Answer::Option { id } if id == "deny")
}

fn suggestions(event: &HookEvent) -> Vec<Value> {
    event.raw.get("permission_suggestions").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// Claude Code's "don't ask again" choices, in words.
fn suggestion_label(suggestion: &Value) -> String {
    let text = |key: &str| suggestion.get(key).and_then(Value::as_str).unwrap_or("");
    let scope = match text("destination") {
        "session" => " for this session",
        "localSettings" | "projectSettings" => " in this project",
        "userSettings" => " everywhere",
        _ => "",
    };
    let what = match text("type") {
        "addRules" => {
            let rules: Vec<String> = suggestion
                .get("rules")
                .and_then(Value::as_array)
                .map(|rules| {
                    rules
                        .iter()
                        .map(|r| {
                            let tool = r.get("toolName").and_then(Value::as_str).unwrap_or("tool");
                            match r.get("ruleContent").and_then(Value::as_str) {
                                Some(content) => format!("{tool}({content})"),
                                None => tool.to_owned(),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            format!("Always allow {}", rules.join(", "))
        }
        "addDirectories" => {
            let dirs: Vec<&str> = suggestion
                .get("directories")
                .and_then(Value::as_array)
                .map(|d| d.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            format!("Allow, and allow access to {}", dirs.join(", "))
        }
        "setMode" if text("mode") == "acceptEdits" => "Allow, and accept edits".to_owned(),
        "setMode" => format!("Allow, and switch to {} mode", text("mode")),
        other => format!("Allow, and apply {other}"),
    };
    format!("{what}{scope}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(tool: Tool, payload: Value) -> HookEvent {
        HookEvent::from_payload(tool, payload)
    }

    fn permission(tool: Tool) -> HookEvent {
        event(
            tool,
            json!({
                "hook_event_name": "PermissionRequest", "tool_name": "Bash", "cwd": "/p",
                "tool_input": {"command": "touch x"},
                "permission_suggestions": [
                    {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "touch:*"}], "behavior": "allow", "destination": "localSettings"},
                    {"type": "setMode", "mode": "acceptEdits", "destination": "session"},
                ],
            }),
        )
    }

    #[test]
    fn which_events_hold() {
        let cases = [
            (Tool::Claude, json!({"hook_event_name": "PermissionRequest"}), true),
            (Tool::Codex, json!({"hook_event_name": "PermissionRequest"}), true),
            (Tool::Codex, json!({"hook_event_name": "Stop"}), false),
            (Tool::Claude, json!({"hook_event_name": "Stop"}), false),
            (Tool::Claude, json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion"}), true),
            (Tool::Claude, json!({"hook_event_name": "PreToolUse", "tool_name": "Bash"}), false),
            (Tool::Claude, json!({"hook_event_name": "PostToolUse"}), false),
        ];
        for (tool, payload, expected) in cases {
            assert_eq!(holdable(&event(tool, payload.clone())), expected, "{tool} {payload}");
        }
    }

    #[test]
    fn permission_options_and_outputs() {
        let ev = permission(Tool::Claude);
        let ask = build(&ev).unwrap();
        let labels: Vec<&str> = ask.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Allow", "Always allow Bash(touch:*) in this project", "Allow, and accept edits for this session", "Deny"]
        );
        assert_eq!((ask.title.as_str(), ask.detail.as_deref()), ("Bash needs permission", Some("touch x")));

        let decision = |id: &str| output(&ev, &Answer::Option { id: id.into() }).unwrap().unwrap()["hookSpecificOutput"]["decision"].clone();
        assert_eq!(decision("allow"), json!({"behavior": "allow"}));
        assert_eq!(decision("deny")["behavior"], "deny");
        assert_eq!(decision("suggestion-1")["updatedPermissions"][0]["mode"], "acceptEdits");
        assert!(output(&ev, &Answer::Option { id: "suggestion-9".into() }).is_err());
        assert!(output(&ev, &Answer::Answers { answers: BTreeMap::new() }).is_err());
        assert_eq!(output(&ev, &Answer::Release), Ok(None));

        let codex: Vec<String> = build(&permission(Tool::Codex)).unwrap().options.into_iter().map(|o| o.id).collect();
        assert_eq!(codex, ["allow", "deny"]);
    }

    #[test]
    fn questions_need_every_answer() {
        let ev = event(
            Tool::Claude,
            json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": {"questions": [
                {"question": "Which db?", "options": [{"label": "sqlite"}, {"label": "pg"}]},
                {"question": "Tests?", "options": [{"label": "yes"}]},
            ]}}),
        );
        assert_eq!(build(&ev).unwrap().questions.len(), 2);
        let answers = |pairs: &[(&str, &str)]| Answer::Answers {
            answers: pairs.iter().map(|(q, a)| (q.to_string(), a.to_string())).collect(),
        };
        assert!(output(&ev, &answers(&[("Which db?", "pg")])).is_err());
        let out = output(&ev, &answers(&[("Which db?", "pg"), ("Tests?", "my own words")])).unwrap().unwrap();
        assert_eq!(out["hookSpecificOutput"]["updatedInput"]["answers"]["Tests?"], "my own words");
        assert_eq!(out["hookSpecificOutput"]["updatedInput"]["questions"][0]["question"], "Which db?");
    }

}
