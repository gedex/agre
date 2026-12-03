//! The hook entry point. It must fail open: whatever goes wrong, exit 0 with no output so the
//! agent falls back to its normal terminal flow.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;

use agre_core::event::now_ms;
use agre_core::{HookEvent, Tool, paths};
use serde_json::{Value, json};

use crate::probe::Probe;

pub fn run(tool: Tool) -> ExitCode {
    std::panic::set_hook(Box::new(|_| {}));
    match std::panic::catch_unwind(move || handle(tool)) {
        Ok(Ok(Some(output))) => println!("{output}"),
        Ok(Ok(None)) => {}
        Ok(Err(error)) => log_error(&format!("{error:#}")),
        Err(_) => log_error("hook panicked"),
    }
    ExitCode::SUCCESS
}

fn handle(tool: Tool) -> anyhow::Result<Option<Value>> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let event = HookEvent::from_payload(tool, serde_json::from_str(&input)?);
    append_line(&paths::events_log(), &serde_json::to_value(&event)?)?;

    let response = Probe::load().respond(&event);
    if let Some(output) = &response {
        let line = json!({"ts_ms": now_ms(), "tool": tool, "response_to": event.event, "session_id": event.session_id, "output": output});
        append_line(&paths::events_log(), &line)?;
    }
    Ok(response)
}

fn append_line(path: &Path, value: &Value) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{value}")?;
    Ok(())
}

fn log_error(message: &str) {
    let _ = append_line(&paths::errors_log(), &json!({"ts_ms": now_ms(), "error": message}));
}
