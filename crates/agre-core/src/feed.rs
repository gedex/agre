//! Feed items: what a session did, shaped like the agent CLIs show it. The pure helpers here turn
//! hook payloads into titles and result summaries; the daemon decides which item an event updates.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_TEXT: usize = 4000;
const MAX_OUTPUT_LINES: usize = 20;
const MAX_DIFF_LINES: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedKind {
    Prompt,
    Tool,
    Question,
    Message,
    TurnEnd,
    Recap,
    Lifecycle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    /// Still running.
    Pending,
    /// Blocked on the user: a permission prompt or a question.
    Waiting,
    Done,
    Failed,
    Denied,
    /// Never finished: the turn ended or was interrupted first.
    Cancelled,
}

impl ItemStatus {
    pub fn is_open(self) -> bool {
        matches!(self, ItemStatus::Pending | ItemStatus::Waiting)
    }

    pub fn label(self) -> &'static str {
        match self {
            ItemStatus::Pending => "running",
            ItemStatus::Waiting => "waiting for you",
            ItemStatus::Done => "done",
            ItemStatus::Failed => "failed",
            ItemStatus::Denied => "denied",
            ItemStatus::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffLine {
    pub sign: char,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    pub options: Vec<String>,
}

/// Rich content under an item's title. Every string is untrusted agent text: render it as text,
/// or as markdown built into elements, never as raw HTML.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Body {
    Markdown(String),
    Output(String),
    Diff(Vec<DiffLine>),
    Todos(Vec<Todo>),
    Questions(Vec<Question>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedItem {
    /// Assigned by the daemon's store; 0 until stored.
    pub id: i64,
    pub ts_ms: u64,
    pub kind: FeedKind,
    pub status: ItemStatus,
    /// Prompt text, tool name, or a one-line description.
    pub title: String,
    /// The tool's main argument, such as the command or the path.
    pub arg: Option<String>,
    /// Result summary, such as "Read 120 lines" or "+3 −1".
    pub meta: Option<String>,
    pub body: Option<Body>,
    pub duration_ms: Option<u64>,
    pub turn: Option<String>,
    pub tool_use_id: Option<String>,
}

impl FeedItem {
    pub fn new(ts_ms: u64, kind: FeedKind, status: ItemStatus, title: impl Into<String>) -> Self {
        Self {
            id: 0,
            ts_ms,
            kind,
            status,
            title: clip(&title.into()),
            arg: None,
            meta: None,
            body: None,
            duration_ms: None,
            turn: None,
            tool_use_id: None,
        }
    }
}

/// Display name and main argument for a tool call, in the spirit of Claude Code's `Bash(ls)`.
pub fn tool_title(tool: &str, input: Option<&Value>, cwd: Option<&str>) -> (String, Option<String>) {
    let field = |key: &str| input.and_then(|i| i.get(key)).and_then(string_or_words);
    let path = |key: &str| field(key).map(|p| relative(&p, cwd));
    let (name, arg) = match tool {
        "Bash" | "shell" | "exec" | "exec_command" | "local_shell" | "unified_exec" => ("Bash".to_owned(), field("command").or(field("cmd"))),
        "Read" => ("Read".to_owned(), path("file_path")),
        "Edit" | "MultiEdit" => ("Update".to_owned(), path("file_path")),
        "Write" => ("Write".to_owned(), path("file_path")),
        "NotebookEdit" => ("Update".to_owned(), path("notebook_path")),
        "Grep" => ("Search".to_owned(), field("pattern")),
        "Glob" => ("Search".to_owned(), field("pattern")),
        "WebFetch" => ("Fetch".to_owned(), field("url")),
        "WebSearch" => ("Web search".to_owned(), field("query")),
        "webrun" | "web_search" => ("Web".to_owned(), web_targets(input)),
        "Task" | "Agent" => ("Agent".to_owned(), field("description")),
        "TodoWrite" | "update_plan" => ("Update todos".to_owned(), None),
        "apply_patch" => ("Update".to_owned(), patch_text(input).map(|p| patch_files(&p, cwd).join(", ")).filter(|f| !f.is_empty())),
        other => match other.strip_prefix("mcp__") {
            Some(rest) => {
                let (server, name) = rest.split_once("__").unwrap_or((rest, ""));
                (format!("{server} · {name}"), None)
            }
            None => (other.to_owned(), field("command").or(path("file_path")).or(path("path"))),
        },
    };
    (name, arg.map(|a| clip(&a)))
}

/// Body shown while a tool call is pending, when its input is worth seeing.
pub fn tool_input_body(tool: &str, input: Option<&Value>) -> Option<Body> {
    let input = input?;
    match tool {
        "TodoWrite" => {
            let todos = input.get("todos")?.as_array()?;
            Some(Body::Todos(
                todos
                    .iter()
                    .filter_map(|t| {
                        Some(Todo {
                            text: clip(t.get("content")?.as_str()?),
                            status: t.get("status").and_then(Value::as_str).unwrap_or("pending").to_owned(),
                        })
                    })
                    .collect(),
            ))
        }
        "update_plan" => {
            let steps = input.get("plan")?.as_array()?;
            Some(Body::Todos(
                steps
                    .iter()
                    .filter_map(|s| {
                        Some(Todo {
                            text: clip(s.get("step")?.as_str()?),
                            status: s.get("status").and_then(Value::as_str).unwrap_or("pending").to_owned(),
                        })
                    })
                    .collect(),
            ))
        }
        "AskUserQuestion" => Some(Body::Questions(questions(input)?)),
        _ => None,
    }
}

/// Result summary and output body from a tool's response.
pub fn tool_result(tool: &str, input: Option<&Value>, response: Option<&Value>) -> (Option<String>, Option<Body>) {
    let Some(response) = response else { return (None, None) };
    let num = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64);
    match tool {
        "Bash" | "shell" | "exec" | "exec_command" | "local_shell" | "unified_exec" => {
            let output = shell_output(response);
            let lines = output.lines().count();
            let exit = response.get("exit_code").and_then(Value::as_i64).filter(|code| *code != 0);
            let meta = if response.get("interrupted").and_then(Value::as_bool) == Some(true) {
                "interrupted".to_owned()
            } else if let Some(code) = exit {
                format!("exit {code}")
            } else if lines == 0 {
                "no output".to_owned()
            } else {
                plural(lines, "line")
            };
            let body = (lines > 0).then(|| Body::Output(head(&output, MAX_OUTPUT_LINES)));
            (Some(meta), body)
        }
        "apply_patch" => {
            let Some(patch) = patch_text(input) else { return (None, None) };
            let lines: Vec<DiffLine> = patch_diff(&patch);
            let added = lines.iter().filter(|l| l.sign == '+').count();
            let removed = lines.iter().filter(|l| l.sign == '-').count();
            (Some(format!("+{added} −{removed}")), Some(Body::Diff(lines.into_iter().take(MAX_DIFF_LINES).collect())))
        }
        "Read" => {
            let lines = response.get("file").and_then(|f| num(f, "numLines"));
            (lines.map(|n| format!("Read {}", plural(n as usize, "line"))), None)
        }
        "Edit" | "MultiEdit" => {
            let Some(hunks) = response.get("structuredPatch").and_then(Value::as_array) else { return (None, None) };
            let lines: Vec<DiffLine> = hunks
                .iter()
                .filter_map(|h| h.get("lines")?.as_array())
                .flatten()
                .filter_map(Value::as_str)
                .map(|line| {
                    let mut chars = line.chars();
                    let sign = chars.next().unwrap_or(' ');
                    DiffLine { sign, text: clip(chars.as_str()) }
                })
                .collect();
            let added = lines.iter().filter(|l| l.sign == '+').count();
            let removed = lines.iter().filter(|l| l.sign == '-').count();
            let shown = lines.into_iter().take(MAX_DIFF_LINES).collect();
            (Some(format!("+{added} −{removed}")), Some(Body::Diff(shown)))
        }
        "Write" => {
            let lines = input.and_then(|i| i.get("content")).and_then(Value::as_str).map(|c| c.lines().count());
            (lines.map(|n| format!("Wrote {}", plural(n, "line"))), None)
        }
        "Grep" | "Glob" => {
            let meta = num(response, "numFiles")
                .map(|n| format!("Found {}", plural(n as usize, "file")))
                .or_else(|| num(response, "numLines").map(|n| format!("Found {}", plural(n as usize, "line"))));
            (meta, None)
        }
        "AskUserQuestion" => {
            let answers = response.get("answers").and_then(Value::as_object);
            let meta = answers.map(|a| a.values().filter_map(Value::as_str).collect::<Vec<_>>().join(", "));
            (meta.filter(|m| !m.is_empty()).map(|m| format!("Answered: {m}")), None)
        }
        _ => (None, None),
    }
}

/// Shell output from Claude (`stdout`/`stderr`) or Codex (a string, or `output`-style fields).
fn shell_output(response: &Value) -> String {
    if let Some(text) = response.as_str() {
        return text.trim_end().to_owned();
    }
    let text = |key: &str| response.get(key).and_then(Value::as_str).unwrap_or("").trim_end();
    let combined = ["output", "aggregated_output", "formatted_output"].into_iter().map(text).find(|s| !s.is_empty());
    match combined {
        Some(output) => output.to_owned(),
        None => [text("stdout"), text("stderr")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"),
    }
}

/// Pages opened and queries searched by Codex's web tool.
fn web_targets(input: Option<&Value>) -> Option<String> {
    let input = input?;
    let list = |key: &str, field: &str| -> Vec<String> {
        input
            .get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(|i| i.get(field).and_then(Value::as_str)).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let mut targets = list("search_query", "q");
    targets.extend(list("open", "ref_id"));
    (!targets.is_empty()).then(|| targets.join(", "))
}

/// The patch body of a Codex `apply_patch` call, given as a string or under a common key.
fn patch_text(input: Option<&Value>) -> Option<String> {
    let input = input?;
    let text = match input {
        Value::String(s) => s.clone(),
        _ => ["input", "patch", "command"].iter().find_map(|k| input.get(*k).and_then(string_or_words))?,
    };
    text.contains("*** Begin Patch").then_some(text)
}

fn patch_files(patch: &str, cwd: Option<&str>) -> Vec<String> {
    patch
        .lines()
        .filter_map(|line| {
            ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
        })
        .map(|path| relative(path.trim(), cwd))
        .collect()
}

fn patch_diff(patch: &str) -> Vec<DiffLine> {
    patch
        .lines()
        .filter(|line| !line.starts_with("***") && !line.starts_with("@@"))
        .filter_map(|line| {
            let mut chars = line.chars();
            let sign = chars.next()?;
            matches!(sign, '+' | '-' | ' ').then(|| DiffLine { sign, text: clip(chars.as_str()) })
        })
        .collect()
}

pub fn questions(input: &Value) -> Option<Vec<Question>> {
    let list = input.get("questions")?.as_array()?;
    Some(
        list.iter()
            .filter_map(|q| {
                Some(Question {
                    question: clip(q.get("question")?.as_str()?),
                    options: q
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|opts| {
                            opts.iter().filter_map(|o| o.get("label").and_then(Value::as_str)).map(clip).collect()
                        })
                        .unwrap_or_default(),
                })
            })
            .collect(),
    )
}

fn string_or_words(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    }
}

fn relative(path: &str, cwd: Option<&str>) -> String {
    cwd.and_then(|cwd| path.strip_prefix(cwd.trim_end_matches('/')))
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn head(text: &str, max_lines: usize) -> String {
    let total = text.lines().count();
    let mut shown: Vec<&str> = text.lines().take(max_lines).collect();
    let hidden = total.saturating_sub(max_lines);
    let extra = format!("… +{hidden} more {}", if hidden == 1 { "line" } else { "lines" });
    if total > max_lines {
        shown.push(&extra);
    }
    clip(&shown.join("\n"))
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

pub fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_TEXT) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

/// "45s", "11m 33s", "1h 2m".
pub fn format_duration(ms: u64) -> String {
    let secs = ms / 1000;
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_titles() {
        let cwd = Some("/repo");
        let cases = [
            ("Bash", json!({"command": "ls -la"}), "Bash", Some("ls -la")),
            ("shell", json!({"command": ["git", "status"]}), "Bash", Some("git status")),
            ("Read", json!({"file_path": "/repo/src/main.rs"}), "Read", Some("src/main.rs")),
            ("Edit", json!({"file_path": "/elsewhere/a.rs"}), "Update", Some("/elsewhere/a.rs")),
            ("Grep", json!({"pattern": "fn main"}), "Search", Some("fn main")),
            ("mcp__claude-in-chrome__navigate", json!({}), "claude-in-chrome · navigate", None),
            ("Mystery", json!({"path": "/repo/x"}), "Mystery", Some("x")),
            ("webrun", json!({"search_query": [{"q": "rust"}], "open": [{"ref_id": "https://a.example"}]}), "Web", Some("rust, https://a.example")),
        ];
        for (tool, input, name, arg) in cases {
            assert_eq!(tool_title(tool, Some(&input), cwd), (name.to_owned(), arg.map(str::to_owned)), "{tool}");
        }
    }

    #[test]
    fn tool_results() {
        let (meta, body) = tool_result("Bash", None, Some(&json!({"stdout": "a\nb\n", "stderr": ""})));
        assert_eq!(meta.as_deref(), Some("2 lines"));
        assert_eq!(body, Some(Body::Output("a\nb".into())));

        let (meta, body) = tool_result("Bash", None, Some(&json!({"stdout": "", "stderr": "", "interrupted": true})));
        assert_eq!((meta.as_deref(), body), (Some("interrupted"), None));

        for codex in [json!("one\ntwo"), json!({"output": "one\ntwo", "exit_code": 0})] {
            let (meta, body) = tool_result("exec", None, Some(&codex));
            assert_eq!((meta.as_deref(), body), (Some("2 lines"), Some(Body::Output("one\ntwo".into()))), "{codex}");
        }
        let (meta, _) = tool_result("exec", None, Some(&json!({"output": "boom", "exit_code": 2})));
        assert_eq!(meta.as_deref(), Some("exit 2"));

        let patch = json!({"input": "*** Begin Patch\n*** Update File: /repo/a.rs\n@@\n keep\n-old\n+new\n*** End Patch"});
        assert_eq!(tool_title("apply_patch", Some(&patch), Some("/repo")), ("Update".to_owned(), Some("a.rs".to_owned())));
        let (meta, body) = tool_result("apply_patch", Some(&patch), Some(&json!("Success")));
        assert_eq!(meta.as_deref(), Some("+1 −1"));
        assert!(matches!(body, Some(Body::Diff(lines)) if lines.len() == 3));

        let patch = json!({"structuredPatch": [{"lines": [" keep", "-old", "+new", "+more"]}]});
        let (meta, body) = tool_result("Edit", None, Some(&patch));
        assert_eq!(meta.as_deref(), Some("+2 −1"));
        let Some(Body::Diff(lines)) = body else { panic!("expected a diff") };
        assert_eq!(lines[1], DiffLine { sign: '-', text: "old".into() });

        let (meta, _) = tool_result("Read", None, Some(&json!({"file": {"numLines": 1}})));
        assert_eq!(meta.as_deref(), Some("Read 1 line"));

        assert_eq!(tool_result("Bash", None, None), (None, None));
    }

    #[test]
    fn long_output_is_cut_with_a_count() {
        let stdout: String = (1..=25).map(|n| format!("{n}\n")).collect();
        let (_, body) = tool_result("Bash", None, Some(&json!({"stdout": stdout})));
        let Some(Body::Output(text)) = body else { panic!("expected output") };
        assert!(text.ends_with("… +5 more lines"));
    }

    #[test]
    fn input_bodies() {
        let todos = json!({"todos": [{"content": "write tests", "status": "in_progress"}]});
        assert_eq!(
            tool_input_body("TodoWrite", Some(&todos)),
            Some(Body::Todos(vec![Todo { text: "write tests".into(), status: "in_progress".into() }]))
        );
        let ask = json!({"questions": [{"question": "Which?", "options": [{"label": "a"}, {"label": "b"}]}]});
        assert_eq!(
            tool_input_body("AskUserQuestion", Some(&ask)),
            Some(Body::Questions(vec![Question { question: "Which?".into(), options: vec!["a".into(), "b".into()] }]))
        );
        assert_eq!(tool_input_body("Bash", Some(&json!({"command": "ls"}))), None);
    }

    #[test]
    fn durations() {
        for (ms, text) in [(999, "0s"), (45_000, "45s"), (693_000, "11m 33s"), (3_720_000, "1h 2m")] {
            assert_eq!(format_duration(ms), text);
        }
    }
}
