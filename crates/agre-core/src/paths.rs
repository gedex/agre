use std::path::PathBuf;

/// The user's home directory.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// agre's state directory: `$AGRE_HOME`, or `~/.agre`.
pub fn agre_home() -> PathBuf {
    std::env::var_os("AGRE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".agre"))
}

pub fn events_log() -> PathBuf {
    agre_home().join("events.jsonl")
}

pub fn errors_log() -> PathBuf {
    agre_home().join("errors.log")
}

/// Unix socket the hook uses to reach `agred`.
pub fn socket() -> PathBuf {
    agre_home().join("agred.sock")
}

pub fn database() -> PathBuf {
    agre_home().join("agred.db")
}

/// M0 probe settings; see `docs/m0.md`.
pub fn probe_config() -> PathBuf {
    agre_home().join("probe.toml")
}
