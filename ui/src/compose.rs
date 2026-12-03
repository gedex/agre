//! Sending a prompt to, or interrupting, a session started with `agre run`. Other sessions get a
//! note saying how to make that possible.

use agre_core::api::PromptRequest;
use agre_core::{Session, SessionState, Tool};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::{Ui, post_json};

pub const RUN_BADGE_LABEL: &str = "Started with agre run: you can send prompts and stop it from here";

/// The marker on sessions agre can type into.
pub fn run_badge() -> impl IntoView {
    view! {
        <span class="run-badge" title=RUN_BADGE_LABEL>
            <span aria-hidden="true">"agre run"</span>
            <span class="visually-hidden">{RUN_BADGE_LABEL}</span>
        </span>
    }
}

pub fn composer(ui: Ui, key: String) -> impl IntoView {
    let session_key = key.clone();
    let session = Memo::new(move |_| ui.sessions.with(|list| list.iter().find(|s| s.key() == session_key).cloned()));
    let asking_key = key.clone();
    let asking = Memo::new(move |_| ui.asks.with(|asks| asks.iter().any(|a| a.key == asking_key)));
    let text = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    let prompt_url = format!("/api/sessions/{key}/prompt");
    let submit = move || {
        let value = text.get_untracked();
        if value.trim().is_empty() || busy.get_untracked() {
            return;
        }
        let url = prompt_url.clone();
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match post_json(&url, &PromptRequest { text: value }).await {
                Ok(()) => {
                    text.set(String::new());
                    ui.announcement.set("Prompt sent".into());
                }
                Err(reason) => error.set(Some(reason)),
            }
            busy.set(false);
        });
    };
    let interrupt_url = format!("/api/sessions/{key}/interrupt");
    let interrupt = move |_| {
        let url = interrupt_url.clone();
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match post_json(&url, &()).await {
                Ok(()) => ui.announcement.set("Stopped".into()),
                Err(reason) => error.set(Some(reason)),
            }
            busy.set(false);
        });
    };

    move || {
        let session = session.get()?;
        if session.state == SessionState::Ended {
            return None;
        }
        if !session.attached {
            return Some(view! {
                <p class="compose-note">
                    "To send prompts or stop this session from here, start it with "<code>{run_command(&session)}</code>"."
                </p>
            }.into_any());
        }
        let working = matches!(session.state, SessionState::Running | SessionState::Waiting);
        let submit = submit.clone();
        let keydown_submit = submit.clone();
        Some(view! {
            <form class="compose" on:submit=move |ev| {
                ev.prevent_default();
                submit();
            }>
                <label class="visually-hidden" for="compose-text">"Prompt for this session"</label>
                <textarea
                    id="compose-text"
                    rows="2"
                    placeholder=if working { "The agent is working. You can send when it finishes." } else { "Send a prompt…" }
                    prop:value=move || text.get()
                    on:input=move |ev| text.set(event_target_value(&ev))
                    on:keydown=move |ev: web_sys::KeyboardEvent| {
                        if ev.key() == "Enter" && (ev.meta_key() || ev.ctrl_key()) {
                            ev.prevent_default();
                            keydown_submit();
                        }
                    }
                ></textarea>
                <div class="compose-actions">
                    {working.then(|| view! {
                        <button type="button" class="danger" disabled=move || busy.get() on:click=interrupt.clone()>"Stop"</button>
                    })}
                    <button
                        type="submit"
                        class="primary"
                        disabled=move || working || asking.get() || busy.get() || text.get().trim().is_empty()
                    >
                        "Send"
                    </button>
                </div>
                <p class="ask-error" role="alert">{move || error.get()}</p>
            </form>
        }.into_any())
    }
}

fn run_command(session: &Session) -> &'static str {
    match session.tool {
        Tool::Claude => "agre run claude",
        Tool::Codex => "agre run codex",
    }
}
