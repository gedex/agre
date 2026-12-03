//! HTTP API, WebSocket feed and the embedded UI. Binds to localhost only; remote devices arrive
//! through `tailscale serve`.

use std::sync::Arc;

use agre_core::ServerMessage;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use tokio::sync::broadcast::error::RecvError;

use crate::AppState;

const SESSION_LIMIT: usize = 200;
const FEED_LIMIT: usize = 300;
/// Clients reconnect after hearing nothing for a few of these.
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(RustEmbed)]
#[folder = "../../ui/dist"]
#[allow_missing = true]
struct Assets;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/sessions", get(sessions))
        .route("/api/sessions/{key}/feed", get(feed))
        .route("/ws", get(websocket))
        .route("/", get(index))
        .route("/{*path}", get(asset))
        .layer(middleware::from_fn_with_state(state.clone(), check_host))
        .with_state(state)
}

/// Rejects requests whose Host is not one of ours, which blocks DNS-rebinding attacks.
async fn check_host(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    if state.allowed_hosts.iter().any(|allowed| allowed == host) {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "unknown host").into_response()
    }
}

async fn sessions(State(state): State<Arc<AppState>>) -> Response {
    match state.store.sessions(SESSION_LIMIT) {
        Ok(sessions) => Json(sessions).into_response(),
        Err(error) => server_error(error),
    }
}

async fn feed(State(state): State<Arc<AppState>>, Path(key): Path<String>) -> Response {
    match state.store.feed(&key, FEED_LIMIT) {
        Ok(items) => Json(items).into_response(),
        Err(error) => server_error(error),
    }
}

/// Browsers always send Origin on a WebSocket upgrade; it must be this server.
fn same_origin(headers: &HeaderMap) -> bool {
    let header = |name| headers.get(name).and_then(|v| v.to_str().ok());
    match (header(header::ORIGIN), header(header::HOST)) {
        (Some(origin), Some(host)) => origin == format!("http://{host}") || origin == format!("https://{host}"),
        _ => false,
    }
}

async fn websocket(State(state): State<Arc<AppState>>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin WebSocket refused").into_response();
    }
    upgrade.on_upgrade(move |socket| stream_updates(socket, state))
}

async fn stream_updates(socket: WebSocket, state: Arc<AppState>) {
    let (mut sink, mut incoming) = socket.split();
    let mut updates = state.updates.subscribe();
    let snapshot = |state: &AppState| {
        state.store.sessions(SESSION_LIMIT).ok().map(|sessions| ServerMessage::Snapshot { sessions })
    };
    let mut pending = snapshot(&state);
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    heartbeat.reset();
    loop {
        if let Some(message) = pending.take() {
            let Ok(text) = serde_json::to_string(&message) else { continue };
            if sink.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
        tokio::select! {
            _ = heartbeat.tick() => pending = Some(ServerMessage::Heartbeat),
            update = updates.recv() => match update {
                Ok(message) => pending = Some(message),
                Err(RecvError::Lagged(_)) => pending = snapshot(&state),
                Err(RecvError::Closed) => return,
            },
            incoming = incoming.next() => match incoming {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

async fn index() -> Response {
    serve_asset("index.html")
}

async fn asset(Path(path): Path<String>) -> Response {
    serve_asset(&path)
}

fn serve_asset(path: &str) -> Response {
    match Assets::get(path) {
        Some(file) => {
            let mime = file.metadata.mimetype().to_owned();
            ([(header::CONTENT_TYPE, mime), (header::CONTENT_SECURITY_POLICY, CSP.to_owned())], file.data).into_response()
        }
        None if path == "index.html" => {
            (StatusCode::SERVICE_UNAVAILABLE, "UI not built: run `trunk build --release` in ui/").into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Agent output is untrusted, so the UI may only run its own script and WebAssembly.
const CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'";

fn server_error(error: anyhow::Error) -> Response {
    eprintln!("agred: {error:#}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_must_match_host() {
        let headers = |origin: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert(header::HOST, "127.0.0.1:7878".parse().unwrap());
            if let Some(origin) = origin {
                h.insert(header::ORIGIN, origin.parse().unwrap());
            }
            h
        };
        assert!(same_origin(&headers(Some("http://127.0.0.1:7878"))));
        assert!(!same_origin(&headers(Some("https://evil.example"))));
        assert!(!same_origin(&headers(None)));
    }
}
