//! SQLite persistence: current session state, raw events, and the feed derived from them. The feed
//! can be rebuilt from the raw events, which happens whenever FEED_VERSION changes.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use agre_core::feed::{self, Body, FeedItem, FeedKind, ItemStatus};
use agre_core::api::Device;
use agre_core::{HookEvent, Session, Tool};
use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

/// Bump when feed or session derivation changes; both are then replayed from stored events.
const FEED_VERSION: i64 = 9;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (key TEXT PRIMARY KEY, json TEXT NOT NULL, updated_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS events (id INTEGER PRIMARY KEY, key TEXT NOT NULL, ts_ms INTEGER NOT NULL, event TEXT NOT NULL, raw TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS devices (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    token_sha TEXT NOT NULL UNIQUE,
    created_ms INTEGER NOT NULL,
    last_seen_ms INTEGER NOT NULL
);
";

/// Seen times are written at most this often per device.
const SEEN_RESOLUTION_MS: u64 = 60_000;

const FEED_SCHEMA: &str = "
DROP TABLE IF EXISTS feed;
CREATE TABLE feed (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    tool_name TEXT,
    tool_use_id TEXT,
    turn TEXT,
    json TEXT NOT NULL
);
CREATE INDEX feed_by_key ON feed (key, id);
CREATE INDEX feed_by_tool_use ON feed (key, tool_use_id);
";

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn in_memory() -> anyhow::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(SCHEMA)?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version != FEED_VERSION {
            rebuild_feed(&mut conn)?;
        }
        Ok(Self { conn: Mutex::new(conn) })
    }

    /// Applies one hook event. Returns the updated session and the feed items it created or
    /// changed. Events without a session id are ignored.
    pub fn record(&self, event: &HookEvent) -> anyhow::Result<Option<(Session, Vec<FeedItem>)>> {
        let Some(id) = event.session_id.as_deref() else { return Ok(None) };
        let key = Session::key_for(event.tool, id);
        let mut conn = self.conn.lock().expect("store mutex poisoned");
        let tx = conn.transaction()?;

        let existing: Option<String> = tx
            .query_row("SELECT json FROM sessions WHERE key = ?1", [&key], |row| row.get(0))
            .optional()?;
        let mut session = match existing {
            Some(json) => serde_json::from_str(&json)?,
            None => Session::new(event).expect("event has a session id"),
        };
        session.apply(event);
        tx.execute(
            "INSERT INTO sessions (key, json, updated_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE SET json = excluded.json, updated_ms = excluded.updated_ms",
            params![key, serde_json::to_string(&session)?, session.updated_ms as i64],
        )?;
        tx.execute(
            "INSERT INTO events (key, ts_ms, event, raw) VALUES (?1, ?2, ?3, ?4)",
            params![key, event.ts_ms as i64, event.event, event.raw.to_string()],
        )?;
        let changed = apply_feed(&tx, &key, event)?;
        tx.commit()?;
        Ok(Some((session, changed)))
    }

    /// Adds a recap line (Claude Code's `away_summary`) to a session's feed.
    pub fn add_recap(&self, key: &str, ts_ms: u64, text: &str) -> anyhow::Result<FeedItem> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut item = FeedItem::new(ts_ms, FeedKind::Recap, ItemStatus::Done, "Recap");
        item.body = Some(Body::Markdown(feed::clip(text)));
        insert(&conn, key, item, None)
    }

    pub fn setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn add_device(&self, name: &str, token_sha: &str, now: u64) -> anyhow::Result<i64> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO devices (name, token_sha, created_ms, last_seen_ms) VALUES (?1, ?2, ?3, ?3)",
            params![name, token_sha, now as i64],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// The paired device holding this token, marking it as seen.
    pub fn device_for(&self, token_sha: &str, now: u64) -> anyhow::Result<Option<i64>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let id: Option<i64> =
            conn.query_row("SELECT id FROM devices WHERE token_sha = ?1", [token_sha], |row| row.get(0)).optional()?;
        if let Some(id) = id {
            conn.execute(
                "UPDATE devices SET last_seen_ms = ?1 WHERE id = ?2 AND last_seen_ms < ?3",
                params![now as i64, id, now.saturating_sub(SEEN_RESOLUTION_MS) as i64],
            )?;
        }
        Ok(id)
    }

    pub fn device_exists(&self, id: i64) -> bool {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row("SELECT 1 FROM devices WHERE id = ?1", [id], |_| Ok(())).optional().ok().flatten().is_some()
    }

    pub fn devices(&self) -> anyhow::Result<Vec<Device>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare("SELECT id, name, created_ms, last_seen_ms FROM devices ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(Device {
                id: row.get(0)?,
                name: row.get(1)?,
                created_ms: row.get::<_, i64>(2)? as u64,
                last_seen_ms: row.get::<_, i64>(3)? as u64,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn remove_device(&self, id: i64) -> anyhow::Result<bool> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        Ok(conn.execute("DELETE FROM devices WHERE id = ?1", [id])? > 0)
    }

    pub fn session(&self, key: &str) -> anyhow::Result<Option<Session>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let json: Option<String> = conn.query_row("SELECT json FROM sessions WHERE key = ?1", [key], |row| row.get(0)).optional()?;
        Ok(json.map(|json| serde_json::from_str(&json)).transpose()?)
    }

    /// Most recently active sessions first.
    pub fn sessions(&self, limit: usize) -> anyhow::Result<Vec<Session>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare("SELECT json FROM sessions ORDER BY updated_ms DESC LIMIT ?1")?;
        let rows = stmt.query_map([limit as i64], |row| row.get::<_, String>(0))?;
        rows.map(|json| Ok(serde_json::from_str(&json?)?)).collect()
    }

    /// The latest `limit` feed items for a session, oldest first.
    pub fn feed(&self, key: &str, limit: usize) -> anyhow::Result<Vec<FeedItem>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut items = query_items(&conn, "WHERE key = ?1 ORDER BY id DESC LIMIT ?2", params![key, limit as i64])?;
        items.reverse();
        Ok(items)
    }
}

/// Replays stored events into the feed and into each session's state.
fn rebuild_feed(conn: &mut Connection) -> anyhow::Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(FEED_SCHEMA)?;
    let events: Vec<(String, i64, String)> = {
        let mut stmt = tx.prepare("SELECT key, ts_ms, raw FROM events ORDER BY id")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let mut sessions: HashMap<String, Option<Session>> = HashMap::new();
    for (key, ts_ms, raw) in events {
        let Some(tool) = key.split_once(':').and_then(|(tool, _)| tool.parse::<Tool>().ok()) else { continue };
        let Ok(raw) = serde_json::from_str::<Value>(&raw) else { continue };
        let mut event = HookEvent::from_payload(tool, raw);
        event.ts_ms = ts_ms as u64;
        apply_feed(&tx, &key, &event)?;
        if let Some(session) = sessions.entry(key.clone()).or_insert_with(|| Session::new(&event)) {
            session.apply(&event);
        }
    }
    for (key, session) in sessions.into_iter().filter_map(|(key, s)| Some((key, s?))) {
        tx.execute(
            "UPDATE sessions SET json = ?1, updated_ms = ?2 WHERE key = ?3",
            params![serde_json::to_string(&session)?, session.updated_ms as i64, key],
        )?;
    }
    tx.pragma_update(None, "user_version", FEED_VERSION)?;
    tx.commit()?;
    Ok(())
}

/// Turns one event into new or updated feed items.
fn apply_feed(tx: &Transaction, key: &str, event: &HookEvent) -> anyhow::Result<Vec<FeedItem>> {
    let raw = &event.raw;
    let text = |field: &str| raw.get(field).and_then(Value::as_str);
    // Claude Code calls a turn `prompt_id`; Codex calls it `turn_id`.
    let turn = text("prompt_id").or(text("turn_id")).map(str::to_owned);
    let tool = event.tool_name.as_deref().unwrap_or("tool");
    let tool_use_id = text("tool_use_id");
    let mut changed = Vec::new();

    match event.event.as_str() {
        "SessionStart" => {
            let title = match text("source") {
                Some("resume") => "Session resumed",
                Some("clear") => "Context cleared",
                Some("compact") => "Context compacted",
                _ => "Session started",
            };
            let item = FeedItem::new(event.ts_ms, FeedKind::Lifecycle, ItemStatus::Done, title);
            changed.push(insert(tx, key, item, None)?);
        }
        "UserPromptSubmit" => {
            let prompt = text("prompt").unwrap_or("");
            let open = query_items(
                tx,
                "WHERE key = ?1 AND kind = 'prompt' AND status IN ('pending', 'waiting') ORDER BY id DESC LIMIT 1",
                params![key],
            )?
            .pop();
            let same_turn = turn.is_some() && open.as_ref().is_some_and(|p| p.turn == turn);
            if same_turn {
                // Typed or injected while the turn runs (queued message, task notification).
                let item = match injected_label(prompt) {
                    Some(label) => FeedItem::new(event.ts_ms, FeedKind::Lifecycle, ItemStatus::Done, label),
                    None => FeedItem::new(event.ts_ms, FeedKind::Prompt, ItemStatus::Done, prompt),
                };
                let mut item = item;
                item.turn = turn;
                changed.push(insert(tx, key, item, None)?);
            } else {
                // A new turn while the last is still open: the last was interrupted (Esc sends no Stop).
                changed.extend(close_open(tx, key, &[FeedKind::Prompt, FeedKind::Tool, FeedKind::Question])?);
                let mut item = FeedItem::new(event.ts_ms, FeedKind::Prompt, ItemStatus::Pending, prompt);
                item.turn = turn;
                changed.push(insert(tx, key, item, None)?);
            }
        }
        "PreToolUse" => {
            let mut item = new_tool_item(event, tool, ItemStatus::Pending);
            item.turn = turn;
            item.tool_use_id = tool_use_id.map(str::to_owned);
            changed.push(insert(tx, key, item, Some(tool))?);
        }
        "PermissionRequest" => {
            let item = match latest_open_tool(tx, key, tool)? {
                Some(mut item) => {
                    item.status = ItemStatus::Waiting;
                    update(tx, &item)?;
                    item
                }
                None => {
                    let mut item = new_tool_item(event, tool, ItemStatus::Waiting);
                    item.turn = turn;
                    insert(tx, key, item, Some(tool))?
                }
            };
            changed.push(item);
        }
        "AgreAllowed" | "AgreDenied" => {
            if let Some(mut item) = latest_open_tool(tx, key, tool)? {
                let allowed = event.event == "AgreAllowed";
                item.status = if allowed { ItemStatus::Pending } else { ItemStatus::Denied };
                if !allowed {
                    item.meta = Some("denied from agre".to_owned());
                }
                update(tx, &item)?;
                changed.push(item);
            }
        }
        "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
            let found = match tool_use_id {
                Some(id) => find_tool_use(tx, key, id)?,
                None => None,
            };
            let mut item = match found.or(latest_open_tool(tx, key, tool)?) {
                Some(item) => item,
                None => insert(tx, key, new_tool_item(event, tool, ItemStatus::Pending), Some(tool))?,
            };
            item.duration_ms = raw.get("duration_ms").and_then(Value::as_u64).or(item.duration_ms);
            match event.event.as_str() {
                "PostToolUse" => {
                    let (meta, body) = feed::tool_result(tool, event.tool_input(), raw.get("tool_response"));
                    item.status = ItemStatus::Done;
                    item.meta = meta;
                    item.body = body.or(item.body.take());
                }
                "PostToolUseFailure" => {
                    let interrupted = raw.get("is_interrupt").and_then(Value::as_bool) == Some(true);
                    item.status = if interrupted { ItemStatus::Cancelled } else { ItemStatus::Failed };
                    item.meta = text("error").map(first_line);
                }
                _ => {
                    item.status = ItemStatus::Denied;
                    item.meta = text("reason").map(first_line);
                }
            }
            update(tx, &item)?;
            changed.push(item);
        }
        "Stop" | "StopFailure" => {
            changed.extend(close_open(tx, key, &[FeedKind::Tool, FeedKind::Question])?);
            let prompt = turn_start(tx, key, turn.as_deref())?;
            let open_prompts = query_items(
                tx,
                "WHERE key = ?1 AND kind = 'prompt' AND status IN ('pending', 'waiting') ORDER BY id",
                params![key],
            )?;
            for mut open in open_prompts {
                open.status = ItemStatus::Done;
                update(tx, &open)?;
                changed.push(open);
            }
            let failed = event.event == "StopFailure";
            if let Some(message) = text("last_assistant_message").filter(|m| !m.trim().is_empty()) {
                let status = if failed { ItemStatus::Failed } else { ItemStatus::Done };
                let mut item = FeedItem::new(event.ts_ms, FeedKind::Message, status, if failed { "Error" } else { "Agent" });
                item.body = Some(Body::Markdown(feed::clip(message)));
                item.turn = turn.clone();
                changed.push(insert(tx, key, item, None)?);
            }
            let duration = prompt.map(|p| event.ts_ms.saturating_sub(p.ts_ms));
            let title = match (failed, duration) {
                (true, _) => format!("Turn failed: {}", text("error").unwrap_or("unknown error")),
                (false, Some(ms)) => format!("Worked for {}", feed::format_duration(ms)),
                (false, None) => "Done".to_owned(),
            };
            let status = if failed { ItemStatus::Failed } else { ItemStatus::Done };
            let mut item = FeedItem::new(event.ts_ms, FeedKind::TurnEnd, status, title);
            item.duration_ms = duration;
            item.turn = turn;
            changed.push(insert(tx, key, item, None)?);
        }
        "AgreInterrupted" => {
            changed.extend(close_open(tx, key, &[FeedKind::Prompt, FeedKind::Tool, FeedKind::Question])?);
            let item = FeedItem::new(event.ts_ms, FeedKind::TurnEnd, ItemStatus::Cancelled, "Interrupted from agre");
            changed.push(insert(tx, key, item, None)?);
        }
        "SessionEnd" => {
            changed.extend(close_open(tx, key, &[FeedKind::Prompt, FeedKind::Tool, FeedKind::Question])?);
            let item = FeedItem::new(event.ts_ms, FeedKind::Lifecycle, ItemStatus::Done, "Session ended");
            changed.push(insert(tx, key, item, None)?);
        }
        _ => {}
    }
    Ok(changed)
}

fn new_tool_item(event: &HookEvent, tool: &str, status: ItemStatus) -> FeedItem {
    let input = event.tool_input();
    let kind = if tool == "AskUserQuestion" { FeedKind::Question } else { FeedKind::Tool };
    let status = if kind == FeedKind::Question && status == ItemStatus::Pending { ItemStatus::Waiting } else { status };
    let (title, arg) = feed::tool_title(tool, input, event.cwd.as_deref());
    let mut item = FeedItem::new(event.ts_ms, kind, status, if kind == FeedKind::Question { "Question".to_owned() } else { title });
    item.arg = arg;
    item.body = feed::tool_input_body(tool, input);
    item
}

/// A short label for harness messages that arrive as prompts but were not typed by the user.
fn injected_label(prompt: &str) -> Option<&'static str> {
    let start = prompt.trim_start();
    if start.starts_with("<task-notification>") {
        Some("Background task update")
    } else if start.starts_with("<agent-message") {
        Some("Message from a subagent")
    } else {
        None
    }
}

fn first_line(text: &str) -> String {
    feed::clip(text.lines().find(|l| !l.trim().is_empty()).unwrap_or(text))
}

fn kind_name(kind: FeedKind) -> &'static str {
    match kind {
        FeedKind::Prompt => "prompt",
        FeedKind::Tool => "tool",
        FeedKind::Question => "question",
        FeedKind::Message => "message",
        FeedKind::TurnEnd => "turn_end",
        FeedKind::Recap => "recap",
        FeedKind::Lifecycle => "lifecycle",
    }
}

fn status_name(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Pending => "pending",
        ItemStatus::Waiting => "waiting",
        ItemStatus::Done => "done",
        ItemStatus::Failed => "failed",
        ItemStatus::Denied => "denied",
        ItemStatus::Cancelled => "cancelled",
    }
}

fn insert(conn: &Connection, key: &str, mut item: FeedItem, tool_name: Option<&str>) -> anyhow::Result<FeedItem> {
    conn.execute(
        "INSERT INTO feed (key, kind, status, tool_name, tool_use_id, turn, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '')",
        params![key, kind_name(item.kind), status_name(item.status), tool_name, item.tool_use_id, item.turn],
    )?;
    item.id = conn.last_insert_rowid();
    update(conn, &item)?;
    Ok(item)
}

fn update(conn: &Connection, item: &FeedItem) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE feed SET status = ?1, json = ?2 WHERE id = ?3",
        params![status_name(item.status), serde_json::to_string(item)?, item.id],
    )?;
    Ok(())
}

fn query_items(conn: &Connection, clause: &str, args: impl rusqlite::Params) -> anyhow::Result<Vec<FeedItem>> {
    let mut stmt = conn.prepare(&format!("SELECT json FROM feed {clause}"))?;
    let rows = stmt.query_map(args, |row| row.get::<_, String>(0))?;
    rows.map(|json| Ok(serde_json::from_str(&json?)?)).collect()
}

fn find_tool_use(conn: &Connection, key: &str, tool_use_id: &str) -> anyhow::Result<Option<FeedItem>> {
    Ok(query_items(conn, "WHERE key = ?1 AND tool_use_id = ?2 ORDER BY id DESC LIMIT 1", params![key, tool_use_id])?
        .pop())
}

fn latest_open_tool(conn: &Connection, key: &str, tool: &str) -> anyhow::Result<Option<FeedItem>> {
    Ok(query_items(
        conn,
        "WHERE key = ?1 AND tool_name = ?2 AND status IN ('pending', 'waiting') ORDER BY id DESC LIMIT 1",
        params![key, tool],
    )?
    .pop())
}

/// The first prompt of `turn`, or the latest prompt when the turn is unknown.
fn turn_start(conn: &Connection, key: &str, turn: Option<&str>) -> anyhow::Result<Option<FeedItem>> {
    let by_turn = match turn {
        Some(turn) => query_items(
            conn,
            "WHERE key = ?1 AND kind = 'prompt' AND turn = ?2 ORDER BY id LIMIT 1",
            params![key, turn],
        )?
        .pop(),
        None => None,
    };
    match by_turn {
        Some(item) => Ok(Some(item)),
        None => Ok(query_items(conn, "WHERE key = ?1 AND kind = 'prompt' ORDER BY id DESC LIMIT 1", params![key])?.pop()),
    }
}

/// Marks every still-open item of these kinds as cancelled.
fn close_open(conn: &Connection, key: &str, kinds: &[FeedKind]) -> anyhow::Result<Vec<FeedItem>> {
    let mut items = query_items(conn, "WHERE key = ?1 AND status IN ('pending', 'waiting') ORDER BY id", params![key])?;
    items.retain(|item| kinds.contains(&item.kind));
    for item in &mut items {
        item.status = ItemStatus::Cancelled;
        update(conn, item)?;
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agre_core::SessionState;
    use serde_json::json;

    fn ev(session: &str, ts: u64, payload: Value) -> HookEvent {
        let mut raw = payload;
        raw["session_id"] = json!(session);
        raw["cwd"] = json!("/repo");
        let mut event = HookEvent::from_payload(Tool::Claude, raw);
        event.ts_ms = ts;
        event
    }

    fn feed_summary(store: &Store, key: &str) -> Vec<(FeedKind, ItemStatus, String)> {
        store.feed(key, 100).unwrap().into_iter().map(|i| (i.kind, i.status, i.title)).collect()
    }

    #[test]
    fn a_turn_with_a_permission_and_a_finished_tool() {
        let store = Store::in_memory().unwrap();
        let steps = [
            json!({"hook_event_name": "UserPromptSubmit", "prompt": "fix it", "prompt_id": "p1"}),
            json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": "t1", "tool_input": {"command": "make"}}),
            json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "make"}}),
            json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "tool_use_id": "t1", "duration_ms": 1200, "tool_response": {"stdout": "ok\n"}}),
            json!({"hook_event_name": "Stop", "prompt_id": "p1", "last_assistant_message": "**Fixed.**"}),
        ];
        let mut last = None;
        for (i, step) in steps.into_iter().enumerate() {
            last = store.record(&ev("a", 1_000 + i as u64 * 30_000, step)).unwrap();
        }
        let (session, _) = last.unwrap();
        assert_eq!(session.state, SessionState::Idle);
        assert_eq!(
            feed_summary(&store, "claude:a"),
            [
                (FeedKind::Prompt, ItemStatus::Done, "fix it".to_owned()),
                (FeedKind::Tool, ItemStatus::Done, "Bash".to_owned()),
                (FeedKind::Message, ItemStatus::Done, "Agent".to_owned()),
                (FeedKind::TurnEnd, ItemStatus::Done, "Worked for 2m 0s".to_owned()),
            ]
        );
        let tool = &store.feed("claude:a", 100).unwrap()[1];
        assert_eq!((tool.arg.as_deref(), tool.meta.as_deref(), tool.duration_ms), (Some("make"), Some("1 line"), Some(1200)));
    }

    #[test]
    fn permission_marks_the_pending_tool_waiting_and_stop_cancels_it() {
        let store = Store::in_memory().unwrap();
        store.record(&ev("a", 1, json!({"hook_event_name": "PreToolUse", "tool_name": "Edit", "tool_use_id": "t1"}))).unwrap();
        let (_, changed) =
            store.record(&ev("a", 2, json!({"hook_event_name": "PermissionRequest", "tool_name": "Edit"}))).unwrap().unwrap();
        assert_eq!((changed.len(), changed[0].status), (1, ItemStatus::Waiting));

        store.record(&ev("a", 3, json!({"hook_event_name": "Stop"}))).unwrap();
        assert_eq!(feed_summary(&store, "claude:a")[0].1, ItemStatus::Cancelled);
    }

    #[test]
    fn failures_and_denials() {
        let store = Store::in_memory().unwrap();
        for (id, outcome) in [
            ("t1", json!({"hook_event_name": "PostToolUseFailure", "error": "exit 1\nmore"})),
            ("t2", json!({"hook_event_name": "PostToolUseFailure", "error": "stopped", "is_interrupt": true})),
            ("t3", json!({"hook_event_name": "PermissionDenied", "reason": "risky"})),
        ] {
            store.record(&ev("a", 1, json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_use_id": id}))).unwrap();
            let mut outcome = outcome;
            outcome["tool_name"] = json!("Bash");
            outcome["tool_use_id"] = json!(id);
            store.record(&ev("a", 2, outcome)).unwrap();
        }
        let items = store.feed("claude:a", 10).unwrap();
        let got: Vec<(ItemStatus, Option<&str>)> = items.iter().map(|i| (i.status, i.meta.as_deref())).collect();
        assert_eq!(got, [(ItemStatus::Failed, Some("exit 1")), (ItemStatus::Cancelled, Some("stopped")), (ItemStatus::Denied, Some("risky"))]);
    }

    #[test]
    fn new_turn_cancels_an_interrupted_one_but_same_turn_messages_do_not() {
        let store = Store::in_memory().unwrap();
        let prompt = |ts, text: &str, turn: &str| {
            store.record(&ev("a", ts, json!({"hook_event_name": "UserPromptSubmit", "prompt": text, "prompt_id": turn}))).unwrap();
        };
        prompt(1, "one", "p1");
        prompt(2, "also this", "p1");
        prompt(3, "<task-notification>\n<task-id>x</task-id>", "p1");
        prompt(4, "two", "p2");
        assert_eq!(
            feed_summary(&store, "claude:a"),
            [
                (FeedKind::Prompt, ItemStatus::Cancelled, "one".to_owned()),
                (FeedKind::Prompt, ItemStatus::Done, "also this".to_owned()),
                (FeedKind::Lifecycle, ItemStatus::Done, "Background task update".to_owned()),
                (FeedKind::Prompt, ItemStatus::Pending, "two".to_owned()),
            ]
        );
    }

    #[test]
    fn questions_wait_for_an_answer() {
        let store = Store::in_memory().unwrap();
        let input = json!({"questions": [{"question": "Which?", "options": [{"label": "red"}]}]});
        store
            .record(&ev("a", 1, json!({"hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_use_id": "q", "tool_input": input})))
            .unwrap();
        assert_eq!(feed_summary(&store, "claude:a")[0], (FeedKind::Question, ItemStatus::Waiting, "Question".to_owned()));
        store
            .record(&ev("a", 2, json!({"hook_event_name": "PostToolUse", "tool_name": "AskUserQuestion", "tool_use_id": "q", "tool_response": {"answers": {"Which?": "red"}}})))
            .unwrap();
        let item = &store.feed("claude:a", 10).unwrap()[0];
        assert_eq!((item.status, item.meta.as_deref()), (ItemStatus::Done, Some("Answered: red")));
        assert!(matches!(item.body, Some(Body::Questions(_))));
    }

    #[test]
    fn feed_rebuilds_from_events_when_the_version_changes() {
        let store = Store::in_memory().unwrap();
        store.record(&ev("a", 1, json!({"hook_event_name": "UserPromptSubmit", "prompt": "hi"}))).unwrap();
        store.record(&ev("a", 2, json!({"hook_event_name": "Stop", "last_assistant_message": "hello"}))).unwrap();
        let before = feed_summary(&store, "claude:a");

        let mut conn = store.conn.lock().unwrap();
        conn.execute_batch("PRAGMA user_version = 0; DELETE FROM feed;").unwrap();
        rebuild_feed(&mut conn).unwrap();
        drop(conn);
        assert_eq!(feed_summary(&store, "claude:a"), before);
    }

    #[test]
    fn codex_turns_group_by_turn_id() {
        let store = Store::in_memory().unwrap();
        let codex = |ts, payload: Value| {
            let mut raw = payload;
            raw["session_id"] = json!("c");
            let mut event = HookEvent::from_payload(Tool::Codex, raw);
            event.ts_ms = ts;
            store.record(&event).unwrap();
        };
        codex(0, json!({"hook_event_name": "UserPromptSubmit", "prompt": "hi", "turn_id": "t1"}));
        codex(500, json!({"hook_event_name": "UserPromptSubmit", "prompt": "and this", "turn_id": "t1"}));
        codex(5_000, json!({"hook_event_name": "Stop", "turn_id": "t1", "last_assistant_message": "done"}));
        let titles: Vec<(FeedKind, ItemStatus, String)> = feed_summary(&store, "codex:c");
        assert_eq!(titles[0], (FeedKind::Prompt, ItemStatus::Done, "hi".to_owned()));
        assert_eq!(titles[1], (FeedKind::Prompt, ItemStatus::Done, "and this".to_owned()));
        assert_eq!(titles[3], (FeedKind::TurnEnd, ItemStatus::Done, "Worked for 5s".to_owned()));
    }

    #[test]
    fn rebuild_rederives_session_state() {
        let store = Store::in_memory().unwrap();
        store.record(&ev("a", 1, json!({"hook_event_name": "UserPromptSubmit", "prompt": "hi"}))).unwrap();
        let mut conn = store.conn.lock().unwrap();
        conn.execute("UPDATE sessions SET json = json_set(json, '$.state', 'ended')", []).unwrap();
        conn.pragma_update(None, "user_version", 0).unwrap();
        rebuild_feed(&mut conn).unwrap();
        drop(conn);
        assert_eq!(store.sessions(1).unwrap()[0].state, SessionState::Running);
    }

    #[test]
    fn ignores_events_without_session() {
        let store = Store::in_memory().unwrap();
        let event = HookEvent::from_payload(Tool::Codex, json!({"hook_event_name": "Stop"}));
        assert!(store.record(&event).unwrap().is_none());
        assert!(store.sessions(10).unwrap().is_empty());
    }
}
