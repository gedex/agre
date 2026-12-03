//! agre's UI: a live list of sessions and each session's activity feed. All agent text is
//! rendered as text or as markdown built into elements; Leptos escapes it.

mod markdown;

use std::cmp::Reverse;

mod asks;
mod compose;
mod devices;

use agre_core::api::Status;
use agre_core::feed::{DiffLine, Question, Todo, format_duration};
use agre_core::{Ask, Body, FeedItem, FeedKind, ItemStatus, ServerMessage, Session, SessionState, Tool};
use futures::StreamExt;
use futures::future::Either;
use gloo_net::websocket::{Message, futures::WebSocket};
use gloo_timers::callback::Interval;
use gloo_timers::future::TimeoutFuture;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use markdown::Markdown;

const RECONNECT_MS: u32 = 1500;
/// The server sends a heartbeat every 15 s; silence this long means the connection is dead.
const SILENCE_MS: u32 = 40_000;
const DETAIL_CHARS: usize = 140;
/// Follow new feed items only when the reader is already this close to the bottom.
const FOLLOW_PX: i32 = 120;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}

#[derive(Clone, Copy)]
pub struct Ui {
    sessions: RwSignal<Vec<Session>>,
    /// Requests waiting for a person, oldest first.
    asks: RwSignal<Vec<Ask>>,
    away: RwSignal<bool>,
    /// None until /api/status answers.
    status: RwSignal<Option<Status>>,
    devices_open: RwSignal<bool>,
    selected: RwSignal<Option<String>>,
    feed: RwSignal<Vec<FeedItem>>,
    connected: RwSignal<bool>,
    announcement: RwSignal<String>,
    /// Wall clock in ms, ticking every second for elapsed timers.
    now: RwSignal<u64>,
    feed_ref: NodeRef<html::Section>,
}

#[component]
fn App() -> impl IntoView {
    let ui = Ui {
        sessions: RwSignal::new(Vec::new()),
        asks: RwSignal::new(Vec::new()),
        away: RwSignal::new(false),
        status: RwSignal::new(None),
        devices_open: RwSignal::new(false),
        selected: RwSignal::new(None),
        feed: RwSignal::new(Vec::new()),
        connected: RwSignal::new(false),
        announcement: RwSignal::new(String::new()),
        now: RwSignal::new(now_ms()),
        feed_ref: NodeRef::new(),
    };
    spawn_local(listen(ui));
    spawn_local(async move {
        if let Some(status) = get_json::<Status>("/api/status").await {
            ui.status.set(Some(status));
        }
    });
    Interval::new(1000, move || ui.now.set(now_ms())).forget();

    let feed_ref = ui.feed_ref;
    Effect::new(move |_| match ui.selected.get() {
        Some(key) => spawn_local(async move {
            let items = fetch_feed(&key).await.unwrap_or_default();
            if ui.selected.get_untracked().as_deref() == Some(key.as_str()) {
                ui.feed.set(items);
                scroll_to_bottom(feed_ref, true);
            }
        }),
        None => ui.feed.set(Vec::new()),
    });

    let conn_label = move || if ui.connected.get() { "live" } else { "reconnecting" };
    let sorted = move || {
        let mut list = ui.sessions.get();
        let asking: Vec<String> = ui.asks.with(|asks| asks.iter().map(|a| a.key.clone()).collect());
        list.sort_by_key(|s| (!asking.contains(&s.key()), rank(s.state), Reverse(s.updated_ms)));
        list
    };
    let is_local = move || ui.status.with(|s| s.as_ref().is_some_and(|s| s.local));
    let toggle_away = move |_| {
        let away = !ui.away.get_untracked();
        spawn_local(async move {
            if post_json("/api/away", &agre_core::api::AwayRequest { away }).await.is_err() {
                ui.announcement.set("Could not change away mode".into());
            }
        });
    };

    view! {
        <header class="bar">
            <h1>"agre"</h1>
            <div class="bar-actions">
                <button
                    class="toggle"
                    aria-pressed=move || if ui.away.get() { "true" } else { "false" }
                    title="When on, permission requests and questions wait here for an answer"
                    on:click=toggle_away
                >
                    "Away"
                </button>
                <Show when=is_local>
                    <button
                        class="plain"
                        aria-pressed=move || if ui.devices_open.get() { "true" } else { "false" }
                        on:click=move |_| ui.devices_open.update(|open| *open = !*open)
                    >
                        "Devices"
                    </button>
                </Show>
                <span class="dot conn" class:ok=move || ui.connected.get() role="img" title=conn_label aria-label=conn_label></span>
            </div>
        </header>
        <p class="visually-hidden" aria-live="polite">{move || ui.announcement.get()}</p>
        <main class="layout" class:detail-open=move || ui.selected.get().is_some()>
            <section class="sessions" aria-label="Sessions">
                {move || asks::needs_you(ui)}
                <Show
                    when=move || !ui.sessions.get().is_empty()
                    fallback=|| view! { <p class="empty">"No sessions yet. Start Claude Code or Codex with agre's hooks installed."</p> }
                >
                    <ul>
                        <For each=sorted key=|s| (s.key(), s.updated_ms, s.attached) children=move |s| session_row(ui, s) />
                    </ul>
                </Show>
            </section>
            <section class="feed" aria-label="Activity" node_ref=feed_ref>
                <Show when=move || ui.devices_open.get()>
                    <devices::Devices ui=ui />
                </Show>
                {move || (!ui.devices_open.get()).then(|| ui.selected.get()).flatten().map(|key| {
                    let ask_key = key.clone();
                    let session_asks = move || ui.asks.get().into_iter().filter(|a| a.key == ask_key).collect::<Vec<_>>();
                    let title = ui.sessions.with(|list| {
                        list.iter().find(|s| s.key() == key).map(|s| (s.project().to_owned(), s.tool))
                    });
                    let attached_key = key.clone();
                    let attached = move || ui.sessions.with(|list| list.iter().any(|s| s.key() == attached_key && s.attached));
                    let compose_key = key.clone();
                    view! {
                        <div class="feed-head">
                            <button class="back" on:click=move |_| ui.selected.set(None)>"Back"</button>
                            {title.map(|(project, tool)| view! {
                                <h2>{tool_icon(tool)}<span>{project}</span>{move || attached().then(compose::run_badge)}</h2>
                            })}
                        </div>
                        <ol class="items">
                            <For
                                each=move || ui.feed.get()
                                key=|item| (item.id, item.status, item.meta.clone(), item.duration_ms)
                                children=move |item| feed_item(ui, item)
                            />
                        </ol>
                        <div class="ask-dock">
                            <For
                                each=session_asks
                                key=|ask| ask.id.clone()
                                children=move |ask| asks::panel(ui, ask)
                            />
                            {compose::composer(ui, compose_key)}
                        </div>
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
                <span class=format!("dot {}", state_class(session.state)) role="img" title=session.state.label() aria-label=session.state.label()></span>
                <span class="project">{session.project().to_owned()}</span>
                <span class="tags">{tool_icon(session.tool)}{session.attached.then(compose::run_badge)}</span>
                <span class="detail">{detail(&session)}</span>
            </button>
        </li>
    }
}

fn feed_item(ui: Ui, item: FeedItem) -> AnyView {
    let status = item.status;
    match item.kind {
        FeedKind::Prompt => {
            let started = item.ts_ms;
            view! {
                <li class="item prompt">
                    <p class="prompt-text">{item.title}</p>
                    {status.is_open().then(|| view! {
                        <p class="working">
                            <span class="dot pending" aria-hidden="true"></span>
                            "working · "{move || format_duration(ui.now.get().saturating_sub(started))}
                        </p>
                    })}
                    {(status == ItemStatus::Cancelled).then(|| view! { <p class="status-note">"interrupted"</p> })}
                </li>
            }
            .into_any()
        }
        FeedKind::Tool | FeedKind::Question => {
            let note = status_note(item.kind, status);
            let duration = item.duration_ms.filter(|ms| *ms >= 1000).map(format_duration);
            let open_body = status == ItemStatus::Failed;
            view! {
                <li class=format!("item tool status-{}", status_class(status))>
                    <div class="tool-head">
                        <span class=format!("dot {}", status_class(status)) role="img" title=status.label() aria-label=status.label()></span>
                        <span class="tool-name">{item.title}</span>
                        {item.arg.map(|arg| view! { <code class="tool-arg">{arg}</code> })}
                    </div>
                    {(note.is_some() || item.meta.is_some() || duration.is_some()).then(|| view! {
                        <p class="tool-meta">
                            {note.map(|n| view! { <span class="status-note">{n}</span> })}
                            {item.meta.map(|m| view! { <span>{m}</span> })}
                            {duration.map(|d| view! { <span>{d}</span> })}
                        </p>
                    })}
                    {item.body.map(|body| body_view(body, open_body))}
                </li>
            }
            .into_any()
        }
        FeedKind::Message => view! {
            <li class=format!("item message status-{}", status_class(status))>
                {item.body.map(|body| body_view(body, true))}
            </li>
        }
        .into_any(),
        FeedKind::TurnEnd => {
            let done_at = clock_time(item.ts_ms);
            view! {
                <li class=format!("item turn-end status-{}", status_class(status))>
                    <span aria-hidden="true">"✻ "</span>{item.title}" · done "{done_at}
                </li>
            }
            .into_any()
        }
        FeedKind::Recap => view! {
            <li class="item recap">
                <span class="recap-label">"recap: "</span>
                {item.body.map(|body| body_view(body, true))}
            </li>
        }
        .into_any(),
        FeedKind::Lifecycle => view! { <li class="item lifecycle">{item.title}</li> }.into_any(),
    }
}

fn body_view(body: Body, open: bool) -> AnyView {
    match body {
        Body::Markdown(text) => view! { <Markdown text=text /> }.into_any(),
        Body::Output(text) => view! {
            <details class="output" open=open>
                <summary>"Output"</summary>
                <pre>{text}</pre>
            </details>
        }
        .into_any(),
        Body::Diff(lines) => view! {
            <details class="output" open=open>
                <summary>"Diff"</summary>
                <pre class="diff">{lines.into_iter().map(diff_line).collect::<Vec<_>>()}</pre>
            </details>
        }
        .into_any(),
        Body::Todos(todos) => view! { <ul class="todos">{todos.into_iter().map(todo).collect::<Vec<_>>()}</ul> }.into_any(),
        Body::Questions(questions) => {
            view! { <div class="questions">{questions.into_iter().map(question).collect::<Vec<_>>()}</div> }.into_any()
        }
    }
}

fn diff_line(line: DiffLine) -> impl IntoView {
    let class = match line.sign {
        '+' => "add",
        '-' => "del",
        _ => "ctx",
    };
    view! { <span class=class>{format!("{}{}\n", line.sign, line.text)}</span> }
}

fn todo(todo: Todo) -> impl IntoView {
    let (mark, class) = match todo.status.as_str() {
        "completed" => ("☒", "done"),
        "in_progress" => ("◐", "active"),
        _ => ("☐", "open"),
    };
    view! { <li class=class><span aria-hidden="true">{mark}" "</span>{todo.text}<span class="visually-hidden">{format!(" ({})", todo.status.replace('_', " "))}</span></li> }
}

fn question(q: Question) -> impl IntoView {
    view! {
        <div class="question">
            <p>{q.question}</p>
            <ul>{q.options.into_iter().map(|o| view! { <li>{o}</li> }).collect::<Vec<_>>()}</ul>
        </div>
    }
}

fn status_note(kind: FeedKind, status: ItemStatus) -> Option<&'static str> {
    match (kind, status) {
        (_, ItemStatus::Pending) => Some("running…"),
        (FeedKind::Question, ItemStatus::Waiting) => Some("waiting for your answer"),
        (_, ItemStatus::Waiting) => Some("waiting for permission"),
        (_, ItemStatus::Failed) => Some("failed"),
        (_, ItemStatus::Denied) => Some("denied"),
        (_, ItemStatus::Cancelled) => Some("not run"),
        (_, ItemStatus::Done) => None,
    }
}

/// The glyph each CLI uses for itself: Claude Code's ✻ and Codex's >_.
fn tool_icon(tool: Tool) -> impl IntoView {
    let (glyph, label, class) = match tool {
        Tool::Claude => ("✻", "Claude Code", "tool-icon claude"),
        Tool::Codex => (">_", "Codex", "tool-icon codex"),
    };
    view! { <span class=class role="img" title=label aria-label=label>{glyph}</span> }
}

async fn listen(ui: Ui) {
    loop {
        if let Ok(socket) = WebSocket::open(&ws_url()) {
            let (_sink, mut stream) = socket.split();
            loop {
                let next = futures::future::select(stream.next(), TimeoutFuture::new(SILENCE_MS));
                let Either::Left((Some(Ok(Message::Text(text))), _)) = next.await else { break };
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
        ServerMessage::Snapshot { sessions } => {
            ui.sessions.set(sessions);
            // A snapshot follows every (re)connect: refill the open feed in case updates were missed.
            if let Some(key) = ui.selected.get_untracked() {
                spawn_local(async move {
                    if let Some(items) = fetch_feed(&key).await
                        && ui.selected.get_untracked().as_deref() == Some(key.as_str())
                    {
                        ui.feed.set(items);
                    }
                });
            }
        }
        ServerMessage::Heartbeat => {}
        ServerMessage::Away { away } => ui.away.set(away),
        ServerMessage::Asks { asks } => {
            let known: Vec<String> = ui.asks.with_untracked(|list| list.iter().map(|a| a.id.clone()).collect());
            if let Some(new) = asks.iter().find(|a| !known.contains(&a.id)) {
                let project = ui.sessions.with_untracked(|list| {
                    list.iter().find(|s| s.key() == new.key).map(|s| s.project().to_owned()).unwrap_or_default()
                });
                ui.announcement.set(format!("{project} needs you: {}", new.title));
            }
            ui.asks.set(asks);
        }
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
                scroll_to_bottom(ui.feed_ref, false);
                ui.feed.update(|items| match items.iter_mut().find(|i| i.id == item.id) {
                    Some(existing) => *existing = item,
                    None => items.push(item),
                });
            }
        }
    }
}

/// Scrolls the feed to its end, unless the reader has scrolled up (`force` skips that check).
fn scroll_to_bottom(feed: NodeRef<html::Section>, force: bool) {
    let Some(el) = feed.get_untracked() else { return };
    let near_bottom = el.scroll_height() - el.scroll_top() - el.client_height() < FOLLOW_PX;
    if force || near_bottom {
        request_animation_frame(move || el.set_scroll_top(el.scroll_height()));
    }
}

async fn fetch_feed(key: &str) -> Option<Vec<FeedItem>> {
    get_json(&format!("/api/sessions/{key}/feed")).await
}

pub async fn get_json<T: serde::de::DeserializeOwned>(url: &str) -> Option<T> {
    let response = gloo_net::http::Request::get(url).send().await.ok()?;
    if !response.ok() {
        return None;
    }
    response.json().await.ok()
}

/// Sends a request and returns the server's reason when it refuses.
pub async fn send_request(request: Result<gloo_net::http::Request, gloo_net::Error>) -> Result<gloo_net::http::Response, String> {
    let response = request
        .map_err(|e| e.to_string())?
        .send()
        .await
        .map_err(|_| "agre is unreachable. Check the connection and try again.".to_owned())?;
    if response.ok() {
        Ok(response)
    } else {
        Err(response.text().await.ok().filter(|t| !t.is_empty()).unwrap_or_else(|| format!("Failed ({})", response.status())))
    }
}

pub async fn post_json<T: serde::Serialize>(url: &str, body: &T) -> Result<(), String> {
    send_request(gloo_net::http::Request::post(url).json(body)).await.map(|_| ())
}

fn ws_url() -> String {
    let location = window().location();
    let scheme = if location.protocol().as_deref() == Ok("https:") { "wss" } else { "ws" };
    format!("{scheme}://{}/ws", location.host().unwrap_or_default())
}

pub fn now_ms() -> u64 {
    js_sys::Date::now() as u64
}

/// "12:03 PM" in the browser's locale.
pub fn clock_time(ts_ms: u64) -> String {
    let date = js_sys::Date::new(&(ts_ms as f64).into());
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"hour".into(), &"numeric".into());
    let _ = js_sys::Reflect::set(&options, &"minute".into(), &"2-digit".into());
    let locale = window().navigator().language().unwrap_or_else(|| "en-US".into());
    date.to_locale_time_string_with_options(&locale, &options).into()
}

/// Sessions that need the user come first, ended ones last.
fn rank(state: SessionState) -> u8 {
    match state {
        SessionState::Waiting => 0,
        SessionState::Running => 1,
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
        SessionState::Running => "running",
        SessionState::Waiting => "waiting",
        SessionState::Idle => "idle",
        SessionState::Ended => "ended",
    }
}

fn status_class(status: ItemStatus) -> &'static str {
    match status {
        ItemStatus::Pending => "pending",
        ItemStatus::Waiting => "waiting",
        ItemStatus::Done => "done",
        ItemStatus::Failed => "failed",
        ItemStatus::Denied => "denied",
        ItemStatus::Cancelled => "cancelled",
    }
}
