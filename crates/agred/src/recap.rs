//! Watches live Claude Code transcripts for recaps (`system` entries with subtype `away_summary`),
//! which no hook reports. This reads an undocumented format, so it is best effort: if the format
//! changes, recaps silently stop appearing. Only lines written after agred first sees a transcript
//! are read.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::time::Duration;

use agre_core::event::now_ms;
use agre_core::{SessionState, Tool};
use serde_json::Value;

use crate::AppState;

const POLL: Duration = Duration::from_secs(5);
const ACTIVE_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
const RECAP_SUFFIX: &str = "(turn off recaps in /config)";

pub fn spawn(state: Arc<AppState>) {
    std::thread::spawn(move || {
        let mut offsets: HashMap<String, u64> = HashMap::new();
        loop {
            std::thread::sleep(POLL);
            poll(&state, &mut offsets);
        }
    });
}

fn poll(state: &AppState, offsets: &mut HashMap<String, u64>) {
    let Ok(sessions) = state.store.sessions(100) else { return };
    let cutoff = now_ms().saturating_sub(ACTIVE_WINDOW_MS);
    for session in sessions {
        if session.tool != Tool::Claude || session.state == SessionState::Ended || session.updated_ms < cutoff {
            continue;
        }
        let Some(path) = session.transcript_path.as_deref() else { continue };
        let Ok(mut file) = File::open(path) else { continue };
        let Ok(len) = file.metadata().map(|m| m.len()) else { continue };
        let key = session.key();
        let offset = *offsets.entry(key.clone()).or_insert(len);
        if len <= offset {
            offsets.insert(key, len.min(offset));
            continue;
        }
        let mut chunk = String::new();
        if file.seek(SeekFrom::Start(offset)).is_err() || file.read_to_string(&mut chunk).is_err() {
            continue;
        }
        // Only consume complete lines; a partial last line is read again next time.
        let Some(end) = chunk.rfind('\n') else { continue };
        offsets.insert(key.clone(), offset + end as u64 + 1);
        for recap in chunk[..end].lines().filter_map(recap_text) {
            state.add_recap(&key, &recap);
        }
    }
}

fn recap_text(line: &str) -> Option<String> {
    let entry: Value = serde_json::from_str(line).ok()?;
    if entry.get("type")?.as_str()? != "system" || entry.get("subtype")?.as_str()? != "away_summary" {
        return None;
    }
    let content = entry.get("content")?.as_str()?;
    Some(content.trim().trim_end_matches(RECAP_SUFFIX).trim_end().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_recaps_only() {
        let recap = r#"{"type":"system","subtype":"away_summary","content":"Drafted the review. Next, post it. (turn off recaps in /config)"}"#;
        assert_eq!(recap_text(recap).as_deref(), Some("Drafted the review. Next, post it."));
        for other in [r#"{"type":"system","subtype":"turn_duration","durationMs":5}"#, r#"{"type":"user"}"#, "not json"] {
            assert_eq!(recap_text(other), None);
        }
    }
}
