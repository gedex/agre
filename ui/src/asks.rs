//! Requests waiting for a person: the "needs you" list and the panel that answers one.

use std::collections::BTreeMap;

use agre_core::ask::AnswerRequest;
use agre_core::feed::{Question, format_duration};
use agre_core::{Answer, Ask, AskKind};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::{Ui, post_json};

/// Links to every session with a waiting request, shown above the session list.
pub fn needs_you(ui: Ui) -> Option<impl IntoView> {
    let asks = ui.asks.get();
    if asks.is_empty() {
        return None;
    }
    let project = move |key: &str| {
        ui.sessions.with(|list| list.iter().find(|s| s.key() == key).map(|s| s.project().to_owned()).unwrap_or_default())
    };
    Some(view! {
        <div class="needs-you">
            <h2>"Needs you"</h2>
            <ul>
                {asks.into_iter().map(|ask| {
                    let key = ask.key.clone();
                    view! {
                        <li>
                            <button class="needs-you-item" on:click=move |_| {
                                ui.devices_open.set(false);
                                ui.selected.set(Some(key.clone()));
                            }>
                                <span class="dot waiting" aria-hidden="true"></span>
                                <span class="project">{project(&ask.key)}</span>
                                <span class="detail">{ask.title}</span>
                            </button>
                        </li>
                    }
                }).collect::<Vec<_>>()}
            </ul>
        </div>
    })
}

pub fn panel(ui: Ui, ask: Ask) -> impl IntoView {
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let (id, sha) = (ask.id.clone(), ask.input_sha.clone());
    let send = Callback::new(move |answer: Answer| {
        let (id, input_sha) = (id.clone(), sha.clone());
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            if let Err(reason) = post_json(&format!("/api/asks/{id}"), &AnswerRequest { input_sha, answer }).await {
                error.set(Some(reason));
            }
            busy.set(false);
        });
    });
    let heading = format!("ask-{}", ask.id);
    let labelled_by = heading.clone();
    let expires = ask.expires_ms;
    let body = match ask.kind {
        AskKind::Permission => permission(ask.options.clone(), send, busy).into_any(),
        AskKind::Question => questions(ask.questions.clone(), send, busy).into_any(),
    };
    view! {
        <section class="ask" aria-labelledby=labelled_by>
            <h3 id=heading>{ask.title}</h3>
            {ask.detail.map(|d| view! { <pre class="ask-detail">{d}</pre> })}
            {body}
            <div class="ask-foot">
                <span class="ask-meta">
                    "waits "{move || format_duration(expires.saturating_sub(ui.now.get()))}" more"
                </span>
                <button class="plain" disabled=move || busy.get() on:click=move |_| send.run(Answer::Release)>
                    "Answer at the computer"
                </button>
            </div>
            <p class="ask-error" role="alert">{move || error.get()}</p>
        </section>
    }
}

fn permission(options: Vec<agre_core::ask::AskOption>, send: Callback<Answer>, busy: RwSignal<bool>) -> impl IntoView {
    view! {
        <div class="ask-actions">
            {options.into_iter().map(|option| {
                let class = match option.id.as_str() {
                    "allow" => "primary",
                    "deny" => "danger",
                    _ => "secondary",
                };
                let id = option.id.clone();
                view! {
                    <button class=class disabled=move || busy.get() on:click=move |_| send.run(Answer::Option { id: id.clone() })>
                        {option.label}
                    </button>
                }
            }).collect::<Vec<_>>()}
        </div>
    }
}

const OTHER: &str = "\u{0}other";

fn questions(list: Vec<Question>, send: Callback<Answer>, busy: RwSignal<bool>) -> impl IntoView {
    // Per question: the chosen option (or OTHER) and the typed answer.
    let choices: Vec<(String, RwSignal<Option<String>>, RwSignal<String>)> =
        list.iter().map(|q| (q.question.clone(), RwSignal::new(None), RwSignal::new(String::new()))).collect();
    let answers = {
        let choices = choices.clone();
        move || -> Option<BTreeMap<String, String>> {
            choices
                .iter()
                .map(|(question, choice, other)| {
                    let answer = match choice.get()? {
                        c if c == OTHER => other.get().trim().to_owned(),
                        c => c,
                    };
                    (!answer.is_empty()).then(|| (question.clone(), answer))
                })
                .collect()
        }
    };
    let ready = {
        let answers = answers.clone();
        move || answers().is_some()
    };
    view! {
        <div class="ask-questions">
            {list.into_iter().zip(choices).enumerate().map(|(n, (q, (_, choice, other)))| {
                let name = format!("q{n}");
                view! {
                    <fieldset>
                        <legend>{q.question}</legend>
                        {q.options.into_iter().map(|label| {
                            let value = label.clone();
                            let checked = label.clone();
                            view! {
                                <label class="choice">
                                    <input
                                        type="radio"
                                        name=name.clone()
                                        prop:checked=move || choice.get().as_deref() == Some(checked.as_str())
                                        on:change=move |_| choice.set(Some(value.clone()))
                                    />
                                    {label}
                                </label>
                            }
                        }).collect::<Vec<_>>()}
                        <label class="choice">
                            <input
                                type="radio"
                                name=name.clone()
                                prop:checked=move || choice.get().as_deref() == Some(OTHER)
                                on:change=move |_| choice.set(Some(OTHER.to_owned()))
                            />
                            "Other: "
                            <input
                                type="text"
                                aria-label="Your own answer"
                                prop:value=move || other.get()
                                on:input=move |ev| {
                                    other.set(event_target_value(&ev));
                                    choice.set(Some(OTHER.to_owned()));
                                }
                            />
                        </label>
                    </fieldset>
                }
            }).collect::<Vec<_>>()}
            <div class="ask-actions">
                <button
                    class="primary"
                    disabled=move || busy.get() || !ready()
                    on:click=move |_| {
                        if let Some(answers) = answers() {
                            send.run(Answer::Answers { answers });
                        }
                    }
                >
                    "Send answers"
                </button>
            </div>
        </div>
    }
}
