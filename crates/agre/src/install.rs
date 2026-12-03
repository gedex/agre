//! Adds and removes agre's hook entries in an agent's settings file, leaving every other entry
//! untouched. agre's entries are recognized by their `agre ... hook --tool <tool>` command.

use std::fs;
use std::path::{Path, PathBuf};

use agre_core::{Tool, paths};
use anyhow::{Context, bail};
use serde_json::{Value, json};

pub struct Options {
    pub tool: Tool,
    pub project: Option<PathBuf>,
    pub timeout: u32,
    pub dry_run: bool,
}

/// Events that wait for an answer get the long timeout; the rest only report.
const BLOCKING_EVENTS: &[&str] = &["PreToolUse", "PermissionRequest", "Stop"];
const REPORT_TIMEOUT_SECS: u32 = 10;

fn events(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Claude => &[
            "SessionStart",
            "SessionEnd",
            "UserPromptSubmit",
            "PreToolUse",
            "PermissionRequest",
            "PostToolUse",
            "PostToolUseFailure",
            "PermissionDenied",
            "Notification",
            "Stop",
            "StopFailure",
            "SubagentStop",
            "PreCompact",
        ],
        Tool::Codex => &[
            "SessionStart",
            "SessionEnd",
            "UserPromptSubmit",
            "PreToolUse",
            "PermissionRequest",
            "PostToolUse",
            "Stop",
        ],
    }
}

fn settings_path(tool: Tool, project: Option<&Path>) -> anyhow::Result<PathBuf> {
    let base = match project {
        Some(dir) => dir.canonicalize().with_context(|| format!("project {} not found", dir.display()))?,
        None => paths::home(),
    };
    Ok(match (tool, project.is_some()) {
        (Tool::Claude, true) => base.join(".claude/settings.local.json"),
        (Tool::Claude, false) => base.join(".claude/settings.json"),
        (Tool::Codex, _) => base.join(".codex/hooks.json"),
    })
}

pub fn install(opts: Options) -> anyhow::Result<String> {
    let path = settings_path(opts.tool, opts.project.as_deref())?;
    let mut settings = read_settings(&path)?;
    let exe = std::env::current_exe()?.canonicalize()?;
    add_hooks(&mut settings, opts.tool, &hook_command(&exe, opts.tool)?, opts.timeout)?;
    if opts.dry_run {
        return Ok(serde_json::to_string_pretty(&settings)?);
    }
    write_settings(&path, &settings)?;
    let mut message = format!("Installed agre hooks for {} in {}", opts.tool, path.display());
    if opts.tool == Tool::Codex {
        message.push_str("\nCodex skips new hooks until you trust them: run /hooks in Codex.");
    }
    Ok(message)
}

pub fn uninstall(opts: Options) -> anyhow::Result<String> {
    let path = settings_path(opts.tool, opts.project.as_deref())?;
    if !path.exists() {
        return Ok(format!("Nothing to remove: {} does not exist", path.display()));
    }
    let mut settings = read_settings(&path)?;
    let removed = remove_hooks(&mut settings, opts.tool);
    if opts.dry_run {
        return Ok(serde_json::to_string_pretty(&settings)?);
    }
    if removed > 0 {
        write_settings(&path, &settings)?;
    }
    Ok(format!("Removed {removed} agre hook(s) from {}", path.display()))
}

fn hook_command(exe: &Path, tool: Tool) -> anyhow::Result<String> {
    let exe = exe.to_str().context("agre's path is not valid UTF-8")?;
    if exe.contains('\'') {
        bail!("agre's path contains a single quote: {exe}");
    }
    Ok(format!("'{exe}' hook --tool {tool}"))
}

fn is_ours(handler: &Value, tool: Tool) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.contains("agre") && c.ends_with(&format!(" hook --tool {tool}")))
}

fn add_hooks(settings: &mut Value, tool: Tool, command: &str, timeout: u32) -> anyhow::Result<()> {
    remove_hooks(settings, tool);
    let root = settings.as_object_mut().context("settings file is not a JSON object")?;
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().context("`hooks` is not a JSON object")?;
    for &event in events(tool) {
        let timeout = if BLOCKING_EVENTS.contains(&event) { timeout } else { REPORT_TIMEOUT_SECS };
        let groups = hooks.entry(event).or_insert_with(|| json!([]));
        let groups = groups.as_array_mut().with_context(|| format!("`hooks.{event}` is not an array"))?;
        groups.push(json!({"hooks": [{"type": "command", "command": command, "timeout": timeout}]}));
    }
    Ok(())
}

/// Removes agre's handlers, then any group, event or `hooks` object that removal left empty.
fn remove_hooks(settings: &mut Value, tool: Tool) -> usize {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return 0;
    };
    let mut removed = 0;
    hooks.retain(|_, groups| {
        let Some(groups) = groups.as_array_mut() else { return true };
        let before = groups.len();
        groups.retain_mut(|group| {
            let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let count = handlers.len();
            handlers.retain(|h| !is_ours(h, tool));
            removed += count - handlers.len();
            count == handlers.len() || !handlers.is_empty()
        });
        before == groups.len() || !groups.is_empty()
    });
    if removed > 0 && hooks.is_empty() {
        settings.as_object_mut().map(|root| root.remove("hooks"));
    }
    removed
}

fn read_settings(path: &Path) -> anyhow::Result<Value> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(json!({})),
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is not valid JSON", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Writes atomically, keeping a one-time backup of the file as it was before agre first touched it.
fn write_settings(path: &Path, settings: &Value) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let backup = path.with_file_name(format!("{}.agre-backup", file_name(path)));
    if path.exists() && !backup.exists() {
        fs::copy(path, &backup).with_context(|| format!("cannot back up {}", path.display()))?;
    }
    let tmp = path.with_file_name(format!("{}.agre-tmp", file_name(path)));
    fs::write(&tmp, format!("{}\n", serde_json::to_string_pretty(settings)?))?;
    fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "'/usr/local/bin/agre' hook --tool claude";

    fn existing() -> Value {
        json!({
            "model": "opus",
            "hooks": {
                "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "lint.sh"}]}]
            }
        })
    }

    #[test]
    fn install_keeps_other_hooks_and_uninstall_restores() {
        let mut settings = existing();
        add_hooks(&mut settings, Tool::Claude, CMD, 600).unwrap();
        assert_eq!(settings["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(settings["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"], 600);
        assert_eq!(settings["hooks"]["Notification"][0]["hooks"][0]["timeout"], REPORT_TIMEOUT_SECS);

        assert_eq!(remove_hooks(&mut settings, Tool::Claude), events(Tool::Claude).len());
        assert_eq!(settings, existing());
    }

    #[test]
    fn install_is_idempotent() {
        let mut once = json!({});
        add_hooks(&mut once, Tool::Codex, "'/x/agre' hook --tool codex", 600).unwrap();
        let mut twice = once.clone();
        add_hooks(&mut twice, Tool::Codex, "'/x/agre' hook --tool codex", 600).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn uninstall_drops_hooks_key_only_when_agre_emptied_it() {
        let mut settings = json!({});
        add_hooks(&mut settings, Tool::Claude, CMD, 600).unwrap();
        remove_hooks(&mut settings, Tool::Claude);
        assert_eq!(settings, json!({}));

        let mut untouched = json!({"hooks": {}});
        assert_eq!(remove_hooks(&mut untouched, Tool::Claude), 0);
        assert_eq!(untouched, json!({"hooks": {}}));
    }

    #[test]
    fn only_matches_own_tool() {
        let handler = json!({"command": CMD});
        assert!(is_ours(&handler, Tool::Claude));
        assert!(!is_ours(&handler, Tool::Codex));
        assert!(!is_ours(&json!({"command": "lint.sh"}), Tool::Claude));
    }

    #[test]
    fn rejects_non_object_settings() {
        assert!(add_hooks(&mut json!([]), Tool::Claude, CMD, 600).is_err());
    }
}
