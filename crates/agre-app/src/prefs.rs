//! The app's own settings, in `~/.agre/app.json`. Launch at login lives with macOS instead.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Start agred when the app opens, unless one is already running.
    pub start_agred: bool,
    /// Notify when a session needs you or finishes its turn.
    pub notify: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { start_agred: true, notify: true }
    }
}

fn path() -> std::path::PathBuf {
    agre_core::paths::agre_home().join("app.json")
}

impl Prefs {
    pub fn load() -> Self {
        std::fs::read(path()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(agre_core::paths::agre_home());
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(path(), json);
        }
    }
}
