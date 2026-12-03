//! SQLite persistence: current session state plus the raw event and feed history.

use std::path::Path;
use std::sync::Mutex;

use agre_core::{FeedItem, HookEvent, Session};
use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (key TEXT PRIMARY KEY, json TEXT NOT NULL, updated_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS events (id INTEGER PRIMARY KEY, key TEXT NOT NULL, ts_ms INTEGER NOT NULL, event TEXT NOT NULL, raw TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS feed (id INTEGER PRIMARY KEY, key TEXT NOT NULL, json TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS feed_by_key ON feed (key, id);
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

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    /// Applies one hook event. Returns the updated session and its new feed item, if any.
    /// Events without a session id are ignored.
    pub fn record(&self, event: &HookEvent) -> anyhow::Result<Option<(Session, Option<FeedItem>)>> {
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
        let item = FeedItem::from_event(event);
        if let Some(item) = &item {
            tx.execute("INSERT INTO feed (key, json) VALUES (?1, ?2)", params![key, serde_json::to_string(item)?])?;
        }
        tx.commit()?;
        Ok(Some((session, item)))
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
        let mut stmt = conn.prepare("SELECT json FROM feed WHERE key = ?1 ORDER BY id DESC LIMIT ?2")?;
        let rows = stmt.query_map(params![key, limit as i64], |row| row.get::<_, String>(0))?;
        let mut items = rows.map(|json| Ok(serde_json::from_str(&json?)?)).collect::<anyhow::Result<Vec<FeedItem>>>()?;
        items.reverse();
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agre_core::{SessionState, Tool};
    use serde_json::json;

    fn ev(session: &str, ts: u64, payload: serde_json::Value) -> HookEvent {
        let mut event = HookEvent::from_payload(Tool::Claude, payload);
        event.session_id = Some(session.into());
        event.ts_ms = ts;
        event
    }

    #[test]
    fn records_state_and_feed_per_session() {
        let store = Store::in_memory().unwrap();
        store.record(&ev("a", 1, json!({"hook_event_name": "UserPromptSubmit", "prompt": "hi"}))).unwrap();
        store.record(&ev("b", 2, json!({"hook_event_name": "SessionStart"}))).unwrap();
        let (session, item) = store
            .record(&ev("a", 3, json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash"})))
            .unwrap()
            .unwrap();
        assert_eq!(session.state, SessionState::Waiting);
        assert!(item.is_some());

        let keys: Vec<String> = store.sessions(10).unwrap().iter().map(Session::key).collect();
        assert_eq!(keys, ["claude:a", "claude:b"]);
        let feed: Vec<String> = store.feed("claude:a", 10).unwrap().into_iter().map(|i| i.text).collect();
        assert_eq!(feed, ["hi", "Asks permission: Bash"]);
        assert_eq!(store.feed("claude:a", 1).unwrap()[0].text, "Asks permission: Bash");
    }

    #[test]
    fn ignores_events_without_session() {
        let store = Store::in_memory().unwrap();
        let event = HookEvent::from_payload(Tool::Codex, json!({"hook_event_name": "Stop"}));
        assert!(store.record(&event).unwrap().is_none());
        assert!(store.sessions(10).unwrap().is_empty());
    }
}
