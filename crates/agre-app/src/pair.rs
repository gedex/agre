//! The Pair a device window: a QR code of a one-time link, apart from the sessions window.

use agre_core::api::Pairing;
use objc2::MainThreadMarker;
use tao::dpi::LogicalSize;
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder, WindowId};
use wry::{WebView, WebViewBuilder};

pub struct PairWindow {
    window: Window,
    webview: WebView,
    /// Paired devices when this code was made; one more means it was used.
    pub devices_before: usize,
}

impl PairWindow {
    pub fn open<T: 'static>(
        target: &EventLoopWindowTarget<T>,
        mtm: MainThreadMarker,
        proxy: EventLoopProxy<T>,
        again: impl Fn() -> T + 'static,
    ) -> anyhow::Result<Self> {
        let window = WindowBuilder::new()
            .with_title("Pair a device")
            .with_inner_size(LogicalSize::new(380.0, 540.0))
            .with_resizable(false)
            .build(target)?;
        let webview = WebViewBuilder::new()
            .with_html(page(&Err("Making a pairing code…".to_owned()), false))
            .with_ipc_handler(move |request| {
                if request.body() == "again" {
                    let _ = proxy.send_event(again());
                }
            })
            .build(&window)?;
        crate::window::focus(&window, mtm);
        Ok(PairWindow { window, webview, devices_before: 0 })
    }

    pub fn show(&mut self, pairing: &Result<Pairing, String>, devices_before: usize, mtm: MainThreadMarker) {
        self.devices_before = devices_before;
        let _ = self.webview.load_html(&page(pairing, pairing.is_err()));
        crate::window::focus(&self.window, mtm);
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }
}

fn page(pairing: &Result<Pairing, String>, retry: bool) -> String {
    let body = match pairing {
        Ok(p) => format!(
            r#"<img src="{qr}" alt="QR code of the pairing link" width="240" height="240">
<p>Scan it with the device's camera, or open this link on it. The device must be on your tailnet.</p>
<p class="url">{url}</p>
<p class="muted" id="left" data-expires="{expires}"></p>
<button id="again" hidden onclick="window.ipc.postMessage('again')">New code</button>"#,
            qr = escape(&p.qr),
            url = escape(&p.url),
            expires = p.expires_ms,
        ),
        Err(message) => format!(
            r#"<p>{}</p>{}"#,
            escape(message),
            if retry { r#"<button onclick="window.ipc.postMessage('again')">Try again</button>"# } else { "" }
        ),
    };
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>
:root {{ color-scheme: light dark; font: 13px -apple-system, system-ui, sans-serif; }}
body {{ margin: 0; padding: 24px; text-align: center; -webkit-user-select: none; cursor: default; }}
img {{ background: #fff; padding: 12px; border-radius: 8px; margin-top: 8px; }}
.url {{ font: 12px ui-monospace, monospace; word-break: break-all; -webkit-user-select: text; cursor: text; }}
.muted {{ color: GrayText; }}
button {{ font: inherit; padding: 4px 14px; }}
</style></head><body>{body}
<script>
const left = document.getElementById('left');
if (left) {{
  const expires = Number(left.dataset.expires);
  const tick = () => {{
    const s = Math.max(0, Math.round((expires - Date.now()) / 1000));
    if (s === 0) {{
      left.textContent = 'This code expired.';
      document.querySelector('img').style.opacity = 0.2;
      document.getElementById('again').hidden = false;
      return;
    }}
    left.textContent = 'Expires in ' + Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
    setTimeout(tick, 1000);
  }};
  tick();
}}
</script></body></html>"#
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
