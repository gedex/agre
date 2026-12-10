//! The agre window: the web UI agred serves, in a native window with WebKit, instead of a
//! browser tab. While it's open the app shows in the Dock and has a menu bar (so ⌘C, ⌘V, ⌘W
//! and ⌘Q work); when it closes the app goes back to living only in the menu bar.

use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use tao::dpi::LogicalSize;
use tao::event_loop::EventLoopWindowTarget;
use tao::platform::macos::{ActivationPolicy, EventLoopWindowTargetExtMacOS};
use tao::window::{Window, WindowBuilder, WindowId};
use wry::{WebView, WebViewBuilder};

use crate::agred;

/// Small touches that make the page behave like an app rather than a site, as a constructed
/// stylesheet because agred's Content-Security-Policy refuses inline `<style>`.
const APP_SCRIPT: &str = r#"
(() => {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`
    button, .session, header, .tags { cursor: default; -webkit-user-select: none; user-select: none; }
    a { cursor: pointer; }
    /* Away and Devices live in the menu bar menu here. */
    .bar-actions > button { display: none !important; }
  `);
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
})();
"#;

pub struct AgreWindow {
    window: Window,
    _webview: WebView,
}

impl AgreWindow {
    pub fn open<T>(target: &EventLoopWindowTarget<T>, mtm: MainThreadMarker) -> anyhow::Result<Self> {
        let window = WindowBuilder::new()
            .with_title("agre")
            .with_inner_size(LogicalSize::new(1100.0, 720.0))
            .with_min_inner_size(LogicalSize::new(380.0, 400.0))
            .build(target)?;
        let home = agred::url();
        let webview = WebViewBuilder::new()
            .with_url(&home)
            .with_initialization_script(APP_SCRIPT)
            .with_navigation_handler(move |url| {
                // Links out of agre open in the browser.
                if url.starts_with(&home) || url == "about:blank" {
                    true
                } else {
                    let _ = std::process::Command::new("open").arg(&url).status();
                    false
                }
            })
            .build(&window)?;
        target.set_activation_policy_at_runtime(ActivationPolicy::Regular);
        focus(&window, mtm);
        Ok(AgreWindow { window, _webview: webview })
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    pub fn focus(&self, mtm: MainThreadMarker) {
        focus(&self.window, mtm);
    }
}

pub fn focus(window: &Window, mtm: MainThreadMarker) {
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

/// After the sessions window closes: back to a menu bar–only app, unless another window is open.
pub fn closed_unless<T>(target: &EventLoopWindowTarget<T>, other_open: bool) {
    if !other_open {
        target.set_activation_policy_at_runtime(ActivationPolicy::Accessory);
    }
}
