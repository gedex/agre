//! HTTP API, WebSocket feed and the embedded UI. Binds to localhost only; remote devices arrive
//! through `tailscale serve` and must be paired. Requests made on this computer need no pairing,
//! and only they can pair or revoke devices.

use std::collections::VecDeque;
use std::sync::Arc;

use agre_core::api::{AwayRequest, Pairing, PromptRequest, RunMessage, Status};
use agre_core::ask::AnswerRequest;
use agre_core::event::now_ms;
use agre_core::{HookEvent, ServerMessage, SessionState};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use tokio::sync::broadcast::error::RecvError;

use crate::AppState;
use crate::asks::AnswerError;
use crate::auth;

const SESSION_LIMIT: usize = 200;
const FEED_LIMIT: usize = 300;
/// Clients reconnect after hearing nothing for a few of these.
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(15);

#[derive(RustEmbed)]
#[folder = "../../ui/dist"]
#[allow_missing = true]
struct Assets;

/// Who is asking: this computer, or a paired device.
#[derive(Debug, Clone, Copy)]
struct Client {
    local: bool,
    device: Option<i64>,
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/status", get(status))
        .route("/api/sessions", get(sessions))
        .route("/api/sessions/{key}/feed", get(feed))
        .route("/api/sessions/{key}/prompt", post(prompt))
        .route("/api/sessions/{key}/interrupt", post(interrupt))
        .route("/api/away", post(set_away))
        .route("/api/asks", get(list_asks))
        .route("/api/asks/{id}", post(answer))
        .route("/api/pair", post(pair))
        .route("/api/devices", get(devices))
        .route("/api/devices/{id}", delete(revoke))
        .route("/pair/{code}", get(redeem))
        .route("/ws", get(websocket))
        .route("/", get(index))
        .route("/{*path}", get(asset))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Checks Host (blocks DNS rebinding), the device cookie for remote requests, and Origin for
/// anything that changes state.
async fn guard(State(state): State<Arc<AppState>>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let is_local_host = state.local_hosts.iter().any(|h| h == host);
    if !is_local_host && state.remote_host().as_deref() != Some(host) {
        return (StatusCode::FORBIDDEN, "unknown host").into_response();
    }
    let local = is_local_host && !auth::forwarded(headers);
    let device = match local {
        true => None,
        false => auth::token_from_cookies(headers)
            .and_then(|token| state.store.device_for(&auth::sha256_hex(token.as_bytes()), now_ms()).ok().flatten()),
    };
    if !local && device.is_none() && !request.uri().path().starts_with("/pair/") {
        return (StatusCode::UNAUTHORIZED, NOT_PAIRED).into_response();
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) && !same_origin(headers) {
        return (StatusCode::FORBIDDEN, "cross-origin request refused").into_response();
    }
    request.extensions_mut().insert(Client { local, device });
    next.run(request).await
}

const NOT_PAIRED: &str = "This device is not paired with agre. On the computer running agre, open it, choose Devices, and scan the pairing code.";

async fn status(State(state): State<Arc<AppState>>, Extension(client): Extension<Client>) -> Json<Status> {
    Json(Status { local: client.local, away: state.is_away(), remote_host: state.remote_host() })
}

async fn set_away(State(state): State<Arc<AppState>>, Json(body): Json<AwayRequest>) -> Response {
    match state.set_away(body.away) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => server_error(error),
    }
}

async fn list_asks(State(state): State<Arc<AppState>>) -> Json<Vec<agre_core::Ask>> {
    Json(state.asks.list())
}

async fn answer(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(body): Json<AnswerRequest>) -> Response {
    match state.asks.answer(&id, body) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(AnswerError::Gone) => (StatusCode::CONFLICT, "already answered or no longer waiting").into_response(),
        Err(AnswerError::Mismatch) => (StatusCode::CONFLICT, "the request changed; reload").into_response(),
        Err(AnswerError::Invalid(reason)) => (StatusCode::BAD_REQUEST, reason).into_response(),
    }
}

async fn pair(State(state): State<Arc<AppState>>, Extension(client): Extension<Client>) -> Response {
    if !client.local {
        return (StatusCode::FORBIDDEN, "pair devices from the computer running agre").into_response();
    }
    let Some(host) = state.refresh_remote_host() else {
        return (StatusCode::CONFLICT, "Tailscale was not found when agred started").into_response();
    };
    let (code, expires_ms) = state.pairings.issue(now_ms());
    let url = format!("https://{host}/pair/{code}");
    match auth::qr_data_url(&url) {
        Ok(qr) => Json(Pairing { url, qr, expires_ms }).into_response(),
        Err(error) => server_error(error),
    }
}

async fn redeem(State(state): State<Arc<AppState>>, Path(code): Path<String>, headers: HeaderMap) -> Response {
    if !state.pairings.redeem(&code, now_ms()) {
        return (StatusCode::GONE, "This pairing code expired or was already used. Make a new one on your computer.")
            .into_response();
    }
    let token = auth::random_hex(32);
    if let Err(error) = state.store.add_device(&auth::device_name(&headers), &auth::sha256_hex(token.as_bytes()), now_ms()) {
        return server_error(error);
    }
    (StatusCode::SEE_OTHER, [(header::SET_COOKIE, auth::session_cookie(&token)), (header::LOCATION, "/".to_owned())]).into_response()
}

async fn devices(State(state): State<Arc<AppState>>, Extension(client): Extension<Client>) -> Response {
    if !client.local {
        return StatusCode::FORBIDDEN.into_response();
    }
    match state.store.devices() {
        Ok(devices) => Json(devices).into_response(),
        Err(error) => server_error(error),
    }
}

async fn revoke(State(state): State<Arc<AppState>>, Extension(client): Extension<Client>, Path(id): Path<i64>) -> Response {
    if !client.local {
        return StatusCode::FORBIDDEN.into_response();
    }
    match state.store.remove_device(id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(error),
    }
}

async fn sessions(State(state): State<Arc<AppState>>) -> Response {
    match state.sessions(SESSION_LIMIT) {
        Ok(sessions) => Json(sessions).into_response(),
        Err(error) => server_error(error),
    }
}

/// Types a prompt into an idle session started with `agre run`.
async fn prompt(State(state): State<Arc<AppState>>, Path(key): Path<String>, Json(body): Json<PromptRequest>) -> Response {
    let text = body.text.trim();
    if text.is_empty() {
        return (StatusCode::BAD_REQUEST, "the prompt is empty").into_response();
    }
    let Some(session) = state.session(&key) else { return StatusCode::NOT_FOUND.into_response() };
    if !session.attached {
        return (StatusCode::CONFLICT, NOT_ATTACHED).into_response();
    }
    if session.state != SessionState::Idle || state.asks.list().iter().any(|a| a.key == key) {
        return (StatusCode::CONFLICT, "the agent is busy; wait until its turn ends").into_response();
    }
    match state.runs.send(&session, RunMessage::Input { text: text.to_owned() }) {
        true => StatusCode::NO_CONTENT.into_response(),
        false => (StatusCode::CONFLICT, NOT_ATTACHED).into_response(),
    }
}

/// Stops the turn of a working session started with `agre run`. Agents send no Stop hook for an
/// interrupt, so agred records the end of the turn itself.
async fn interrupt(State(state): State<Arc<AppState>>, Path(key): Path<String>) -> Response {
    let Some(session) = state.session(&key) else { return StatusCode::NOT_FOUND.into_response() };
    if !matches!(session.state, SessionState::Running | SessionState::Waiting) {
        return (StatusCode::CONFLICT, "the agent is not working on anything").into_response();
    }
    if !state.runs.send(&session, RunMessage::Interrupt) {
        return (StatusCode::CONFLICT, NOT_ATTACHED).into_response();
    }
    let event = HookEvent::from_payload(
        session.tool,
        serde_json::json!({"hook_event_name": "AgreInterrupted", "session_id": session.id}),
    );
    state.ingest(&event);
    StatusCode::NO_CONTENT.into_response()
}

const NOT_ATTACHED: &str = "this session was not started with `agre run`, or it has ended";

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

async fn websocket(
    State(state): State<Arc<AppState>>,
    Extension(client): Extension<Client>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !same_origin(&headers) {
        return (StatusCode::FORBIDDEN, "cross-origin WebSocket refused").into_response();
    }
    upgrade.on_upgrade(move |socket| stream_updates(socket, state, client))
}

/// Everything a client needs after (re)connecting.
fn snapshot(state: &AppState) -> Vec<ServerMessage> {
    let mut messages = Vec::new();
    if let Ok(sessions) = state.sessions(SESSION_LIMIT) {
        messages.push(ServerMessage::Snapshot { sessions });
    }
    messages.push(ServerMessage::Away { away: state.is_away() });
    messages.push(ServerMessage::Asks { asks: state.asks.list() });
    messages
}

async fn stream_updates(socket: WebSocket, state: Arc<AppState>, client: Client) {
    let (mut sink, mut incoming) = socket.split();
    let mut updates = state.updates.subscribe();
    let mut pending: VecDeque<ServerMessage> = snapshot(&state).into();
    let mut heartbeat = tokio::time::interval(HEARTBEAT);
    heartbeat.reset();
    loop {
        while let Some(message) = pending.pop_front() {
            let Ok(text) = serde_json::to_string(&message) else { continue };
            if sink.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
        tokio::select! {
            _ = heartbeat.tick() => {
                // A revoked device loses its live feed within one heartbeat.
                if client.device.is_some_and(|id| !state.store.device_exists(id)) {
                    let _ = sink.send(Message::Close(None)).await;
                    return;
                }
                pending.push_back(ServerMessage::Heartbeat);
            }
            update = updates.recv() => match update {
                Ok(message) => pending.push_back(message),
                Err(RecvError::Lagged(_)) => pending.extend(snapshot(&state)),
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
