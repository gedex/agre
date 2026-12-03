//! Pairing phones and other devices, and revoking them. Only shown on the computer running agred.

use agre_core::api::{Device, Pairing};
use agre_core::feed::format_duration;
use gloo_timers::future::TimeoutFuture;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::{Ui, clock_time, get_json, send_request};

const POLL_MS: u32 = 2000;

#[component]
pub fn Devices(ui: Ui) -> impl IntoView {
    let devices = RwSignal::new(Vec::<Device>::new());
    let pairing = RwSignal::new(None::<Pairing>);
    let error = RwSignal::new(None::<String>);
    let heading = NodeRef::<html::H2>::new();
    let refresh = move || {
        spawn_local(async move {
            if let Some(list) = get_json::<Vec<Device>>("/api/devices").await {
                devices.set(list);
            }
        })
    };
    refresh();
    Effect::new(move |_| {
        if let Some(h) = heading.get() {
            let _ = h.focus();
        }
    });

    let pair = move |_| {
        error.set(None);
        spawn_local(async move {
            let started = devices.with_untracked(Vec::len);
            match send_request(gloo_net::http::Request::post("/api/pair").build()).await {
                Ok(response) => match response.json::<Pairing>().await {
                    Ok(p) => {
                        let expires = p.expires_ms;
                        pairing.set(Some(p));
                        // Watch for the new device until the code expires.
                        while crate::now_ms() < expires && pairing.with_untracked(|p| p.as_ref().is_some_and(|p| p.expires_ms == expires)) {
                            TimeoutFuture::new(POLL_MS).await;
                            if let Some(list) = get_json::<Vec<Device>>("/api/devices").await {
                                let paired = list.len() > started;
                                let name = list.last().map(|d| d.name.clone()).unwrap_or_default();
                                devices.set(list);
                                if paired {
                                    pairing.set(None);
                                    ui.announcement.set(format!("{name} paired"));
                                    break;
                                }
                            }
                        }
                        pairing.update(|p| {
                            if p.as_ref().is_some_and(|p| p.expires_ms == expires) {
                                *p = None;
                            }
                        });
                    }
                    Err(_) => error.set(Some("Unexpected reply from agre".into())),
                },
                Err(reason) => error.set(Some(reason)),
            }
        });
    };
    let revoke = move |id: i64| {
        spawn_local(async move {
            match send_request(gloo_net::http::Request::delete(&format!("/api/devices/{id}")).build()).await {
                Ok(_) => refresh(),
                Err(reason) => error.set(Some(reason)),
            }
        })
    };
    let remote_host = move || ui.status.with(|s| s.as_ref().and_then(|s| s.remote_host.clone()));

    view! {
        <div class="devices">
            <div class="feed-head">
                <button class="plain" on:click=move |_| ui.devices_open.set(false)>"Close"</button>
                <h2 tabindex="-1" node_ref=heading>"Devices"</h2>
            </div>
            <p>
                "Paired devices see every session and can answer requests while away mode is on. They reach this computer through Tailscale, so they must be on your tailnet."
            </p>
            {move || match remote_host() {
                Some(host) => view! {
                    <p>"Devices reach agre at "<code>{format!("https://{host}")}</code>", on your tailnet only. Set it up once on this computer with "<code>"tailscale serve --bg 7878"</code>", or "<code>"tailscale serve --bg --https=8443 7878"</code>" if port 443 is taken."</p>
                }.into_any(),
                None => view! { <p>"Tailscale wasn't found when agred started, so devices can't pair. Start Tailscale, then restart agred."</p> }.into_any(),
            }}
            <button class="primary" disabled=move || remote_host().is_none() || pairing.with(Option::is_some) on:click=pair>"Pair a device"</button>
            {move || pairing.get().map(|p| view! {
                <div class="pairing">
                    <img src=p.qr alt="QR code of the pairing link" width="240" height="240" />
                    <p>"Scan with the device's camera. The code works once and expires in "{move || format_duration(p.expires_ms.saturating_sub(ui.now.get()))}"."</p>
                    <p class="pair-url"><code>{p.url}</code></p>
                </div>
            })}
            <p class="ask-error" role="alert">{move || error.get()}</p>
            <h3>"Paired"</h3>
            {move || if devices.with(Vec::is_empty) {
                view! { <p class="empty">"No devices yet."</p> }.into_any()
            } else {
                view! {
                    <ul class="device-list">
                        {devices.get().into_iter().map(|d| {
                            let id = d.id;
                            let name = d.name.clone();
                            view! {
                                <li>
                                    <span class="project">{d.name}</span>
                                    <span class="detail">{format!("paired {} · last seen {}", clock_time(d.created_ms), clock_time(d.last_seen_ms))}</span>
                                    <button class="danger" aria-label=format!("Revoke {name}") on:click=move |_| revoke(id)>"Revoke"</button>
                                </li>
                            }
                        }).collect::<Vec<_>>()}
                    </ul>
                }.into_any()
            }}
        </div>
    }
}
