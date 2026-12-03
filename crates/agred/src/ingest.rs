//! Receives hook events on the Unix socket. Only processes running as this user may connect.

use std::sync::Arc;

use agre_core::HookEvent;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use crate::AppState;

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

fn same_user(stream: &UnixStream) -> bool {
    // SAFETY: getuid has no preconditions and cannot fail.
    let me = unsafe { libc::getuid() };
    stream.peer_cred().is_ok_and(|cred| cred.uid() == me)
}

async fn handle(stream: UnixStream, state: Arc<AppState>) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        match serde_json::from_str::<HookEvent>(&line) {
            Ok(event) => state.ingest(&event),
            Err(error) => eprintln!("agred: bad event line: {error}"),
        }
    }
}
