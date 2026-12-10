//! The event loop: the menu bar icon and menu, a poller that asks agred how things are, and the
//! sessions, pairing and Settings windows. Everything UI happens on the main thread; the poller and macOS callbacks
//! send `UserEvent`s to it.

use std::time::Duration;

use objc2::MainThreadMarker;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
use tray_icon::menu::accelerator::{Accelerator, Code, Modifiers};
use tray_icon::menu::{CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{TrayIcon, TrayIconBuilder};

use agre_core::api::Pairing;

use crate::agred::{self, Daemon, Snapshot};
use crate::devices::DevicesMenu;
use crate::notices::Tracker;
use crate::notify::{self, Permission};
use crate::pair::PairWindow;
use crate::prefs::Prefs;
use crate::settings::{Settings, Toggle};
use crate::status::{self, Dot};
use crate::tray::{self, Counts, Look};
use crate::{alert, login};
use crate::window::{self, AgreWindow};

const POLL: Duration = Duration::from_secs(2);
/// Polls agred may miss before the windows that need it close.
const MISSES: u32 = 2;

enum UserEvent {
    Poll(Option<Snapshot>),
    Menu(MenuId),
    Toggle(Toggle, bool),
    Permission(Permission),
    Paired(Result<Pairing, String>),
    PairAgain,
}

struct Items {
    /// The tray menu's NSMenu, for styling the state line (item 0). That line is enabled so
    /// macOS doesn't dim its dot; clicking it does nothing.
    ns_menu: *mut std::ffi::c_void,
    state: MenuItem,
    start_stop: MenuItem,
    summary: MenuItem,
    open: MenuItem,
    away: CheckMenuItem,
    devices: DevicesMenu,
    settings: MenuItem,
    quit: MenuItem,
    /// The same two, in the app menu shown while the window is open (with ⌘, and ⌘Q).
    app_settings: MenuItem,
    app_quit: MenuItem,
}

impl Items {
    fn new() -> Self {
        Items {
            ns_menu: std::ptr::null_mut(),
            state: MenuItem::new("agred is stopped", true, None),
            start_stop: MenuItem::new("Start agred", true, None),
            summary: MenuItem::new("", false, None),
            open: MenuItem::new("View sessions", true, None),
            away: CheckMenuItem::new("Away", true, false, None),
            devices: DevicesMenu::new(),
            settings: MenuItem::new("Settings…", true, None),
            quit: MenuItem::new("Quit agre", true, None),
            app_settings: MenuItem::new("Settings…", true, Some(Accelerator::new(Modifiers::META, Code::Comma))),
            app_quit: MenuItem::new("Quit agre", true, Some(Accelerator::new(Modifiers::META, Code::KeyQ))),
        }
    }

    /// The menu bar at the top of the screen while the agre window is open.
    fn app_menu(&self) -> Menu {
        let menu = Menu::new();
        let app = Submenu::with_items(
            "agre",
            true,
            &[
                &PredefinedMenuItem::about(Some("About agre"), None),
                &PredefinedMenuItem::separator(),
                &self.app_settings,
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::hide(None),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &PredefinedMenuItem::separator(),
                &self.app_quit,
            ],
        );
        let edit = Submenu::with_items(
            "Edit",
            true,
            &[
                &PredefinedMenuItem::undo(None),
                &PredefinedMenuItem::redo(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::cut(None),
                &PredefinedMenuItem::copy(None),
                &PredefinedMenuItem::paste(None),
                &PredefinedMenuItem::select_all(None),
            ],
        );
        let window = Submenu::with_items(
            "Window",
            true,
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::fullscreen(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::close_window(None),
            ],
        );
        if let (Ok(app), Ok(edit), Ok(window)) = (app, edit, window) {
            let _ = menu.append_items(&[&app, &edit, &window]);
        }
        menu
    }

    fn menu(&mut self) -> Menu {
        let menu = Menu::new();
        let _ = menu.append_items(&[
            &self.state,
            &self.start_stop,
            &PredefinedMenuItem::separator(),
            &self.summary,
            &self.open,
            &self.away,
            &self.devices.submenu,
            &PredefinedMenuItem::separator(),
            &self.settings,
            &PredefinedMenuItem::separator(),
            &self.quit,
        ]);
        self.ns_menu = menu.ns_menu();
        menu
    }
}

pub fn run() -> ! {
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    event_loop.set_activation_policy(ActivationPolicy::Accessory);
    let proxy = event_loop.create_proxy();
    {
        let proxy = std::sync::Mutex::new(proxy.clone());
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            let _ = proxy.lock().unwrap().send_event(UserEvent::Menu(event.id));
        })));
    }
    spawn_poller(proxy.clone());

    let mtm = MainThreadMarker::new().expect("the event loop runs on the main thread");
    let mut prefs = Prefs::load();
    let mut daemon = Daemon::default();
    let mut tracker = Tracker::default();
    let mut items = Items::new();
    let settings = {
        let proxy = std::sync::Mutex::new(proxy.clone());
        Settings::new(mtm, move |toggle, on| {
            let _ = proxy.lock().unwrap().send_event(UserEvent::Toggle(toggle, on));
        })
    };
    let mut tray: Option<TrayIcon> = None;
    let mut last: Option<Snapshot> = None;
    let mut agre_window: Option<AgreWindow> = None;
    let mut pair_window: Option<PairWindow> = None;
    let mut misses = 0;
    let app_menu = items.app_menu();

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                match TrayIconBuilder::new()
                    .with_menu(Box::new(items.menu()))
                    .with_icon_templated(tray::icon(Look::Stopped))
                    .with_tooltip("agre")
                    .build()
                {
                    Ok(icon) => tray = Some(icon),
                    Err(error) => eprintln!("agre: cannot show the menu bar icon: {error}"),
                }
                app_menu.init_for_nsapp();
                if prefs.start_agred {
                    start(&mut daemon);
                }
                if prefs.notify {
                    notify::ask(|_| {});
                }
                show(&mut items, tray.as_ref(), &mut daemon, last.as_ref());
            }
            Event::UserEvent(UserEvent::Poll(snapshot)) => {
                if let Some(snapshot) = &snapshot
                    && prefs.notify
                {
                    for notice in tracker.update(&snapshot.sessions) {
                        notify::post(&notice.key, &notice.title, &notice.body);
                    }
                }
                misses = if snapshot.is_some() { 0 } else { misses + 1 };
                if misses >= MISSES {
                    close_windows(&mut agre_window, &mut pair_window, target);
                }
                if let (Some(open), Some(snapshot)) = (&pair_window, &snapshot)
                    && snapshot.devices.len() > open.devices_before
                {
                    pair_window = None;
                    window::closed_unless(target, agre_window.is_some());
                }
                last = snapshot;
                show(&mut items, tray.as_ref(), &mut daemon, last.as_ref());
            }
            Event::UserEvent(UserEvent::Menu(id)) => {
                if id == items.start_stop.id() {
                    if daemon.owns_running() {
                        daemon.stop();
                        last = None;
                        close_windows(&mut agre_window, &mut pair_window, target);
                    } else {
                        start(&mut daemon);
                    }
                    show(&mut items, tray.as_ref(), &mut daemon, last.as_ref());
                } else if id == items.open.id() {
                    show_window(&mut agre_window, target, mtm);
                } else if id == items.away.id() {
                    // The check mark follows agred's answer on the next poll.
                    let away = last.as_ref().is_some_and(|s| s.away);
                    items.away.set_checked(away);
                    std::thread::spawn(move || agred::set_away(!away));
                } else if id == items.devices.pair.id() {
                    open_pairing(&mut pair_window, target, mtm, &proxy);
                } else if let Some(device) = items.devices.removing(&id).cloned() {
                    let detail = format!("{} will lose access to agre. To use it again, pair it again.", device.name);
                    if alert::confirm(mtm, &format!("Remove {}?", device.name), &detail, "Remove") {
                        std::thread::spawn(move || agred::revoke(device.id));
                    }
                } else if id == items.settings.id() || id == items.app_settings.id() {
                    settings.set(Toggle::LaunchAtLogin, login::enabled());
                    settings.set(Toggle::StartAgred, prefs.start_agred);
                    settings.set(Toggle::Notify, prefs.notify);
                    ask_permission(&proxy);
                    settings.show(mtm);
                } else if id == items.quit.id() || id == items.app_quit.id() {
                    daemon.stop();
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(UserEvent::Toggle(toggle, on)) => match toggle {
                Toggle::LaunchAtLogin => {
                    if let Err(error) = login::set(on) {
                        eprintln!("agre: cannot change launch at login: {error}");
                    }
                    settings.set(Toggle::LaunchAtLogin, login::enabled());
                }
                Toggle::StartAgred => {
                    prefs.start_agred = on;
                    prefs.save();
                }
                Toggle::Notify => {
                    prefs.notify = on;
                    prefs.save();
                    if on {
                        let proxy = std::sync::Mutex::new(proxy.clone());
                        notify::ask(move |_| {
                            let proxy = proxy.lock().unwrap().clone();
                            ask_permission(&proxy);
                        });
                    }
                }
            },
            Event::UserEvent(UserEvent::Permission(permission)) => settings.set_permission(permission),
            Event::UserEvent(UserEvent::PairAgain) => open_pairing(&mut pair_window, target, mtm, &proxy),
            Event::UserEvent(UserEvent::Paired(pairing)) => {
                let before = last.as_ref().map_or(0, |s| s.devices.len());
                if let Some(open) = &mut pair_window {
                    open.show(&pairing, before, mtm);
                }
            }
            // Opening agre.app again (Finder, Spotlight, the Dock) while it runs.
            Event::Reopen { .. } if last.is_some() => show_window(&mut agre_window, target, mtm),
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. }
                if agre_window.as_ref().is_some_and(|w| w.id() == window_id) =>
            {
                agre_window = None;
                window::closed_unless(target, pair_window.is_some());
            }
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. }
                if pair_window.as_ref().is_some_and(|w| w.id() == window_id) =>
            {
                pair_window = None;
                window::closed_unless(target, agre_window.is_some());
            }
            Event::LoopDestroyed => daemon.stop(),
            _ => {}
        }
    })
}

fn show_window<T>(agre_window: &mut Option<AgreWindow>, target: &tao::event_loop::EventLoopWindowTarget<T>, mtm: MainThreadMarker) {
    match agre_window {
        Some(open) => open.focus(mtm),
        None => match AgreWindow::open(target, mtm) {
            Ok(opened) => *agre_window = Some(opened),
            Err(error) => eprintln!("agre: cannot open the window: {error:#}"),
        },
    }
}

/// Opens (or brings forward) the pairing window and asks agred for a fresh code.
fn open_pairing(
    pair_window: &mut Option<PairWindow>,
    target: &tao::event_loop::EventLoopWindowTarget<UserEvent>,
    mtm: MainThreadMarker,
    proxy: &EventLoopProxy<UserEvent>,
) {
    if pair_window.is_none() {
        match PairWindow::open(target, mtm, proxy.clone(), || UserEvent::PairAgain) {
            Ok(opened) => *pair_window = Some(opened),
            Err(error) => return eprintln!("agre: cannot open the pairing window: {error:#}"),
        }
    }
    let proxy = proxy.clone();
    std::thread::spawn(move || {
        let _ = proxy.send_event(UserEvent::Paired(agred::pair()));
    });
}

/// agred went away: nothing in these windows works without it.
fn close_windows<T>(
    agre_window: &mut Option<AgreWindow>,
    pair_window: &mut Option<PairWindow>,
    target: &tao::event_loop::EventLoopWindowTarget<T>,
) {
    if agre_window.is_some() || pair_window.is_some() {
        *agre_window = None;
        *pair_window = None;
        window::closed_unless(target, false);
    }
}

fn start(daemon: &mut Daemon) {
    if let Err(error) = daemon.start() {
        eprintln!("agre: {error:#}");
    }
}

fn ask_permission(proxy: &EventLoopProxy<UserEvent>) {
    let proxy = std::sync::Mutex::new(proxy.clone());
    notify::permission(move |permission| {
        let _ = proxy.lock().unwrap().send_event(UserEvent::Permission(permission));
    });
}

fn spawn_poller(proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        loop {
            if proxy.send_event(UserEvent::Poll(agred::snapshot())).is_err() {
                return;
            }
            std::thread::sleep(POLL);
        }
    });
}

/// Brings the icon and menu in line with the latest snapshot.
fn show(items: &mut Items, tray: Option<&TrayIcon>, daemon: &mut Daemon, last: Option<&Snapshot>) {
    let owned = daemon.owns_running();
    let running = last.is_some();
    let counts = last.map(|s| Counts::of(&s.sessions, agre_core::event::now_ms())).unwrap_or_default();
    let (dot, state) = match (running, owned) {
        (true, true) => (Dot::Running, "agred is running"),
        (true, false) => (Dot::Running, "agred is running (started outside agre)"),
        (false, true) => (Dot::Starting, "agred is starting…"),
        (false, false) => (Dot::Stopped, "agred is stopped"),
    };
    status::set(items.ns_menu, 0, dot, state);
    items.start_stop.set_text(if owned { "Stop agred" } else { "Start agred" });
    items.start_stop.set_enabled(owned || !running);
    items.summary.set_text(if running { counts.summary() } else { "Start agred to watch sessions".to_owned() });
    items.open.set_enabled(running);
    items.away.set_enabled(running);
    items.away.set_checked(last.is_some_and(|s| s.away));
    items.devices.submenu.set_enabled(running);
    if let Some(snapshot) = last {
        items.devices.update(&snapshot.devices, agre_core::event::now_ms());
    }
    if let Some(tray) = tray {
        let _ = tray.set_icon_templated(Some(tray::icon(Look::of(running, counts))));
        tray.set_title((counts.needs_you > 0).then(|| counts.needs_you.to_string()).as_deref());
    }
}
