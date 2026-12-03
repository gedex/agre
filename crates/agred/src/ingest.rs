//! Receives hook events on the Unix socket. Only processes running as this user may connect.
//!
//! A line with `"hold": true` comes from a hook that waits for an answer. agred replies `Done` at
//! once unless away mode is on; then it replies `Held`, shows the request on every device, and
//! replies `Done` with the hook output when a device answers, the hold time runs out, or away mode
//! ends. A closed connection means the agent stopped waiting.

use std::sync::Arc;

use agre_core::api::RunMessage;
use agre_core::ask::{self, HoldReply};
use agre_core::event::now_ms;
use agre_core::{Answer, AskKind, HookEvent, Session};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};

use crate::AppState;
use crate::auth::{random_hex, sha256_hex};

pub async fn serve(listener: UnixListener, state: Arc<AppState>) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                eprintln!("agred: accept failed: {error}");
                continue;
            }
        };
        if !same_user(&stream) {
            eprintln!("agred: refused a socket connection from another user");
            continue;
        }
        tokio::spawn(handle(stream, state.clone()));
    }
}

/// Refuses only a peer known to be someone else. A hook often writes its line and exits before
/// this runs, and macOS cannot read a departed peer's credentials; the socket's 0700 folder
/// already keeps other users out.
fn same_user(stream: &UnixStream) -> bool {
    // SAFETY: getuid has no preconditions and cannot fail.
    let me = unsafe { libc::getuid() };
    stream.peer_cred().map_or(true, |cred| cred.uid() == me)
}

async fn handle(stream: UnixStream, state: Arc<AppState>) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(mut value) = serde_json::from_str::<Value>(&line) else {
            eprintln!("agred: bad event line");
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("runner") {
            if let Ok(RunMessage::Hello { run_id }) = serde_json::from_value(value) {
                serve_run(&state, &run_id, &mut lines, &mut write).await;
            }
            return;
        }
        let hold = value.as_object_mut().and_then(|o| o.remove("hold")).and_then(|v| v.as_bool()) == Some(true);
        let event = match serde_json::from_value::<HookEvent>(value) {
            Ok(event) => event,
            Err(error) => {
                eprintln!("agred: bad event line: {error}");
                continue;
            }
        };
        state.ingest(&event);
        if hold {
            hold_for_answer(&state, &event, &mut lines, &mut write).await;
            return;
        }
    }
}

/// Forwards prompts and interrupts to an `agre run` until it disconnects.
async fn serve_run(state: &AppState, run_id: &str, lines: &mut Lines<BufReader<OwnedReadHalf>>, write: &mut OwnedWriteHalf) {
    let (tag, mut commands) = state.runs.connect(run_id);
    let latest = state.runs.latest(run_id);
    if let Some(key) = &latest {
        state.broadcast_session(key);
    }
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => if send(write, &command).await.is_err() { break },
                None => break,
            },
            line = lines.next_line() => if !matches!(line, Ok(Some(_))) { break },
        }
    }
    state.runs.disconnect(run_id, tag);
    if let Some(key) = state.runs.latest(run_id) {
        state.broadcast_session(&key);
    }
}

async fn hold_for_answer(state: &AppState, event: &HookEvent, lines: &mut Lines<BufReader<OwnedReadHalf>>, write: &mut OwnedWriteHalf) {
    let ask = match (state.is_away() && ask::holdable(event), event.session_id.as_deref()) {
        (true, Some(session_id)) => ask::build(event).map(|mut ask| {
            let now = now_ms();
            ask.id = random_hex(16);
            ask.key = Session::key_for(event.tool, session_id);
            ask.input_sha = sha256_hex(fingerprint(event).as_bytes());
            ask.created_ms = now;
            ask.expires_ms = now + state.hold.as_millis() as u64;
            ask
        }),
        _ => None,
    };
    let Some(ask) = ask else {
        let _ = send(write, &HoldReply::Done { output: None }).await;
        return;
    };
    if send(write, &HoldReply::Held).await.is_err() {
        return;
    }

    let id = ask.id.clone();
    let kind = ask.kind;
    let receiver = state.asks.open(ask, event.clone());
    state.broadcast_asks();
    let answer = tokio::select! {
        answer = receiver => answer.ok(),
        _ = tokio::time::sleep(state.hold) => None,
        // The hook wrote nothing more, so this resolves only when the agent stops waiting.
        _ = lines.next_line() => {
            state.asks.remove(&id);
            state.broadcast_asks();
            return;
        }
    };
    state.asks.remove(&id);
    state.broadcast_asks();

    let output = answer.as_ref().and_then(|a| ask::output(event, a).ok().flatten());
    if send(write, &HoldReply::Done { output }).await.is_err() {
        return;
    }
    if let Some(follow_up) = answer.and_then(|a| follow_up(event, kind, &a)) {
        state.ingest(&follow_up);
    }
}

/// What the answer was given for: the event and its tool input.
fn fingerprint(event: &HookEvent) -> String {
    json!([event.event, event.tool_name, event.tool_input()]).to_string()
}

/// agre's own event recording what a device decided, so the feed shows it and survives rebuilds.
fn follow_up(event: &HookEvent, kind: AskKind, answer: &Answer) -> Option<HookEvent> {
    let name = match (kind, answer) {
        (_, Answer::Release) => return None,
        (AskKind::Permission, a) if ask::is_denial(a) => "AgreDenied",
        (AskKind::Permission, _) => "AgreAllowed",
        _ => return None,
    };
    let mut raw = json!({"hook_event_name": name, "session_id": event.session_id, "tool_name": event.tool_name});
    for key in ["prompt_id", "turn_id"] {
        if let Some(value) = event.raw.get(key) {
            raw[key] = value.clone();
        }
    }
    Some(HookEvent::from_payload(event.tool, raw))
}

async fn send(write: &mut OwnedWriteHalf, reply: &impl serde::Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_string(reply).map_err(std::io::Error::other)?;
    line.push('\n');
    write.write_all(line.as_bytes()).await
}
