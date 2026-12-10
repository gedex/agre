//! agre.app: a menu bar app that runs agred, shows how sessions are doing, and notifies when one
//! needs you or finishes. The daemon stays a separate program; this only starts and watches it.

#[cfg(target_os = "macos")]
mod agred;
#[cfg(target_os = "macos")]
mod alert;
#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod devices;
#[cfg(target_os = "macos")]
mod login;
#[cfg(target_os = "macos")]
mod notify;
mod notices;
mod prefs;
#[cfg(target_os = "macos")]
mod pair;
#[cfg(target_os = "macos")]
mod settings;
#[cfg(target_os = "macos")]
mod status;
#[cfg(target_os = "macos")]
mod tray;
#[cfg(target_os = "macos")]
mod window;

fn main() {
    #[cfg(target_os = "macos")]
    app::run();
    #[cfg(not(target_os = "macos"))]
    {
        eprintln!("agre.app runs on macOS only; run `agred` directly.");
        std::process::exit(1);
    }
}
