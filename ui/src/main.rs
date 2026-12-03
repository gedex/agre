//! agre's UI: a live list of sessions and each session's activity feed. All agent text is
//! rendered as plain text; Leptos escapes it.

use std::cmp::Reverse;

use agre_core::{FeedItem, FeedKind, ServerMessage, Session, SessionState};
use futures::StreamExt;
use gloo_net::websocket::{Message, futures::WebSocket};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;

const RECONNECT_MS: u32 = 1500;
const DETAIL_CHARS: usize = 140;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[derive(Clone, Copy)]
struct Ui {
    sessions: RwSignal<Vec<Session>>,
    selected: RwSignal<Option<String>>,
    feed: RwSignal<Vec<FeedItem>>,
    connected: RwSignal<bool>,
    announcement: RwSignal<String>,
}

#[component]
fn App() -> impl IntoView {
    let ui = Ui {
        sessions: RwSignal::new(Vec::new()),
        selected: RwSignal::new(None),
        feed: RwSignal::new(Vec::new()),
        connected: RwSignal::new(false),
        announcement: RwSignal::new(String::new()),
    };
    spawn_local(listen(ui));

    Effect::new(move |_| match ui.selected.get() {
        Some(key) => spawn_local(async move {
            let items = fetch_feed(&key).await.unwrap_or_default();
            if ui.selected.get_untracked().as_deref() == Some(key.as_str()) {
                ui.feed.set(items);
            }
        }),
        None => ui.feed.set(Vec::new()),
    });

    let sorted = move || {
        let mut list = ui.sessions.get();
        list.sort_by_key(|s| (rank(s.state), Reverse(s.updated_ms)));
        list
    };

    view! {
        <header class="bar">
            <h1>"agre"</h1>
            <span class="conn" class:ok=move || ui.connected.get()>
                {move || if ui.connected.get() { "live" } else { "reconnecting…" }}
            </span>
        </header>
        <p class="visually-hidden" aria-live="polite">{move || ui.announcement.get()}</p>
        <main class="layout" class:detail-open=move || ui.selected.get().is_some()>
            <section class="sessions" aria-label="Sessions">
                <Show
                    when=move || !ui.sessions.get().is_empty()
                    fallback=|| view! { <p class="empty">"No sessions yet. Start Claude Code or Codex with agre's hooks installed."</p> }
                >
                    <ul>
                        <For each=sorted key=|s| (s.key(), s.updated_ms) children=move |s| session_row(ui, s) />
                    </ul>
                </Show>
            </section>
            <section class="feed" aria-label="Activity">
                {move || ui.selected.get().map(|key| {
                    let title = ui.sessions.with(|list| {
                        list.iter().find(|s| s.key() == key).map(|s| format!("{} · {}", s.project(), s.tool))
                    });
                    view! {
                        <div class="feed-head">
                            <button class="back" on:click=move |_| ui.selected.set(None)>"Back"</button>
                            <h2>{title.unwrap_or_default()}</h2>
                        </div>
                        <ol>
                            <For
                                each=move || ui.feed.get().into_iter().enumerate()
                                key=|(index, item)| (*index, item.ts_ms)
                                children=|(_, item)| view! {
                                    <li class=format!("item {}", kind_class(item.kind))>
                                        <span class="kind">{kind_label(item.kind)}</span>
                                        <p>{item.text}</p>
                                    </li>
                                }
                            />
                        </ol>
                    }
                })}
            </section>
        </main>
    }
}

fn session_row(ui: Ui, session: Session) -> impl IntoView {
    let key = session.key();
    let active_key = key.clone();
    let active = move || ui.selected.get().as_deref() == Some(active_key.as_str());
    view! {
        <li>
            <button
                class="session"
                class:active=active.clone()
                aria-current=move || active().then_some("true")
                on:click=move |_| ui.selected.set(Some(key.clone()))
            >
                <span class=format!("state {}", state_class(session.state))>{session.state.label()}</span>
                <span class="project">{session.project().to_owned()}</span>
                <span class="tool">{session.tool.as_str()}</span>
                <span class="detail">{detail(&session)}</span>
            </button>
        </li>
    }
}

async fn listen(ui: Ui) {
    loop {
        if let Ok(socket) = WebSocket::open(&ws_url()) {
            let (_sink, mut stream) = socket.split();
            while let Some(Ok(Message::Text(text))) = stream.next().await {
                ui.connected.set(true);
                if let Ok(message) = serde_json::from_str::<ServerMessage>(&text) {
                    apply(ui, message);
                }
            }
        }
        ui.connected.set(false);
        TimeoutFuture::new(RECONNECT_MS).await;
    }
}

fn apply(ui: Ui, message: ServerMessage) {
    match message {
        ServerMessage::Snapshot { sessions } => ui.sessions.set(sessions),
        ServerMessage::Session { session } => {
            let key = session.key();
            let was_waiting = ui.sessions.with_untracked(|list| {
                list.iter().any(|s| s.key() == key && s.state == SessionState::Waiting)
            });
            if session.state == SessionState::Waiting && !was_waiting {
                ui.announcement.set(format!("{} ({}) needs you", session.project(), session.tool));
            }
            ui.sessions.update(|list| match list.iter_mut().find(|s| s.key() == key) {
                Some(existing) => *existing = session,
                None => list.push(session),
            });
        }
        ServerMessage::Feed { key, item } => {
            if ui.selected.get_untracked().as_deref() == Some(key.as_str()) {
                ui.feed.update(|items| items.push(item));
            }
        }
    }
}

async fn fetch_feed(key: &str) -> Option<Vec<FeedItem>> {
    let response = gloo_net::http::Request::get(&format!("/api/sessions/{key}/feed")).send().await.ok()?;
    response.json().await.ok()
}

fn ws_url() -> String {
    let location = window().location();
    let scheme = if location.protocol().as_deref() == Ok("https:") { "wss" } else { "ws" };
    format!("{scheme}://{}/ws", location.host().unwrap_or_default())
}

/// Sessions that need the user come first, ended ones last.
fn rank(state: SessionState) -> u8 {
    match state {
        SessionState::Waiting => 0,
        SessionState::Running | SessionState::Starting => 1,
        SessionState::Idle => 2,
        SessionState::Ended => 3,
    }
}

fn detail(session: &Session) -> String {
    if let Some(tool) = &session.current_tool {
        return format!("using {tool}");
    }
    let text = session.last_message.as_deref().or(session.last_prompt.as_deref()).unwrap_or("");
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    match line.char_indices().nth(DETAIL_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

fn state_class(state: SessionState) -> &'static str {
    match state {
        SessionState::Starting => "starting",
        SessionState::Running => "running",
        SessionState::Waiting => "waiting",
        SessionState::Idle => "idle",
        SessionState::Ended => "ended",
    }
}

fn kind_class(kind: FeedKind) -> &'static str {
    match kind {
        FeedKind::Prompt => "prompt",
        FeedKind::Tool => "tool",
        FeedKind::Permission => "permission",
        FeedKind::Message => "message",
        FeedKind::Lifecycle => "lifecycle",
    }
}

fn kind_label(kind: FeedKind) -> &'static str {
    match kind {
        FeedKind::Prompt => "You",
        FeedKind::Tool => "Tool",
        FeedKind::Permission => "Permission",
        FeedKind::Message => "Agent",
        FeedKind::Lifecycle => "Session",
    }
}
