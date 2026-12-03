//! The hook entry point. It must fail open: whatever goes wrong, exit 0 with no output so the
//! agent falls back to its normal terminal flow.

use std::fs::{self, OpenOptions};
use std::io::{IsTerminal, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use agre_core::event::now_ms;
use agre_core::{HookEvent, Tool, paths};
use serde_json::{Value, json};

use crate::probe::Probe;

pub fn run(tool: Tool) -> ExitCode {
    if std::io::stdin().is_terminal() {
        eprintln!("agre hook is run by the agent's hooks and reads one event as JSON on stdin; there is nothing to do by hand.");
        return ExitCode::SUCCESS;
    }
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
    // One JSON value, without waiting for EOF in case the agent keeps stdin open.
    let payload: Value = serde_json::Deserializer::from_reader(std::io::stdin().lock())
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("empty hook payload"))??;
    let event = HookEvent::from_payload(tool, payload);
    let line = serde_json::to_value(&event)?;
    append_line(&paths::events_log(), &line)?;
    send_to_daemon(&line);

    let response = Probe::load().respond(&event);
    if let Some(output) = &response {
        let line = json!({"ts_ms": now_ms(), "tool": tool, "response_to": event.event, "session_id": event.session_id, "output": output});
        append_line(&paths::events_log(), &line)?;
    }
    Ok(response)
}

/// Best effort: when agred is not running the event is only in the log file.
fn send_to_daemon(line: &Value) {
    let Ok(mut stream) = UnixStream::connect(paths::socket()) else { return };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
    let _ = writeln!(stream, "{line}");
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
