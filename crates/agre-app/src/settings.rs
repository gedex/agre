//! The Settings window: launch at login, starting agred, and notifications.

use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSControlStateValueOff, NSControlStateValueOn, NSLayoutAttribute, NSStackView,
    NSStackViewGravity, NSTextField, NSUserInterfaceLayoutOrientation, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWorkspace,
};
use objc2_foundation::{NSEdgeInsets, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};

use crate::notify::Permission;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    LaunchAtLogin,
    StartAgred,
    Notify,
}

impl Toggle {
    const ALL: [Toggle; 3] = [Toggle::LaunchAtLogin, Toggle::StartAgred, Toggle::Notify];

    fn tag(self) -> isize {
        self as isize + 1
    }

    fn title(self) -> &'static str {
        match self {
            Toggle::LaunchAtLogin => "Launch agre at login",
            Toggle::StartAgred => "Start agred when agre opens",
            Toggle::Notify => "Notify when a session needs you or finishes",
        }
    }
}

type Sink = Box<dyn Fn(Toggle, bool) + Send + Sync>;
static SINK: OnceLock<Sink> = OnceLock::new();

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AgreSettingsTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}
    unsafe impl NSWindowDelegate for Target {}

    impl Target {
        #[unsafe(method(toggled:))]
        fn toggled(&self, sender: &NSButton) {
            let on = sender.state() == NSControlStateValueOn;
            if let (Some(toggle), Some(sink)) = (Toggle::ALL.into_iter().find(|t| t.tag() == sender.tag()), SINK.get()) {
                sink(toggle, on);
            }
        }

        #[unsafe(method(openNotificationSettings:))]
        fn open_notification_settings(&self, _sender: &AnyObject) {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str("x-apple.systempreferences:com.apple.Notifications-Settings.extension")) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY: NSObject's init on a class with no ivars.
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

pub struct Settings {
    window: Retained<NSWindow>,
    boxes: Vec<(Toggle, Retained<NSButton>)>,
    status: Retained<NSTextField>,
    _target: Retained<Target>,
}

impl Settings {
    /// Builds the window (hidden). `sink` receives each checkbox change.
    pub fn new(mtm: MainThreadMarker, sink: impl Fn(Toggle, bool) + Send + Sync + 'static) -> Self {
        let _ = SINK.set(Box::new(sink));
        let target = Target::new(mtm);
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(420.0, 180.0));
        // SAFETY: a standard titled, closable window; it stays alive in `Settings`.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the window is owned here, so AppKit must not free it on close.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str("agre Settings"));
        window.setDelegate(Some(ProtocolObject::from_ref(&*target)));

        let boxes: Vec<(Toggle, Retained<NSButton>)> = Toggle::ALL
            .into_iter()
            .map(|toggle| {
                // SAFETY: the target outlives the button (both live in `Settings`).
                let button = unsafe {
                    NSButton::checkboxWithTitle_target_action(&NSString::from_str(toggle.title()), Some(&target), Some(sel!(toggled:)), mtm)
                };
                button.setTag(toggle.tag());
                (toggle, button)
            })
            .collect();
        let status = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        // SAFETY: as above.
        let open = unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str("Open Settings"), Some(&target), Some(sel!(openNotificationSettings:)), mtm)
        };
        let row = NSStackView::new(mtm);
        row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        row.addView_inGravity(&status, NSStackViewGravity::Leading);
        row.addView_inGravity(&open, NSStackViewGravity::Trailing);

        let stack = NSStackView::new(mtm);
        stack.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        stack.setAlignment(NSLayoutAttribute::Leading);
        stack.setSpacing(10.0);
        stack.setEdgeInsets(NSEdgeInsets { top: 20.0, left: 24.0, bottom: 20.0, right: 24.0 });
        for (_, button) in &boxes {
            stack.addArrangedSubview(button);
        }
        stack.addArrangedSubview(&row);
        let content: &NSView = &stack;
        window.setContentView(Some(content));
        Settings { window, boxes, status, _target: target }
    }

    pub fn show(&self, mtm: MainThreadMarker) {
        self.window.center();
        self.window.makeKeyAndOrderFront(None);
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    }

    pub fn set(&self, toggle: Toggle, on: bool) {
        if let Some((_, button)) = self.boxes.iter().find(|(t, _)| *t == toggle) {
            button.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        }
    }

    pub fn set_permission(&self, permission: Permission) {
        let text = match permission {
            Permission::Allowed => "● Notifications allowed",
            Permission::Denied => "○ Notifications are off in System Settings",
            Permission::NotAsked => "○ Notifications not set up yet",
            Permission::Unavailable => "○ Notifications need agre.app",
        };
        self.status.setStringValue(&NSString::from_str(text));
    }
}
