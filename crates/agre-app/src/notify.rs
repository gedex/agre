//! macOS notifications through UserNotifications. They need a real app bundle with an
//! identifier, so outside agre.app (e.g. `cargo run`) everything here quietly does nothing.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotificationRequest, UNNotificationSettings,
    UNNotificationSound, UNUserNotificationCenter,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Allowed,
    Denied,
    NotAsked,
    /// Not running as agre.app.
    Unavailable,
}

fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

/// Asks macOS for permission (it shows its prompt only the first time).
pub fn ask(done: impl Fn(bool) + 'static) {
    let Some(center) = center() else {
        done(false);
        return;
    };
    let block = RcBlock::new(move |granted: Bool, _error: *mut NSError| done(granted.as_bool()));
    center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &block);
}

/// Reports whether notifications are allowed; `done` runs on another thread.
pub fn permission(done: impl Fn(Permission) + 'static) {
    let Some(center) = center() else {
        done(Permission::Unavailable);
        return;
    };
    let block = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
        // SAFETY: the settings object is valid for the duration of the callback.
        let status = unsafe { settings.as_ref() }.authorizationStatus();
        done(match status {
            UNAuthorizationStatus::NotDetermined => Permission::NotAsked,
            UNAuthorizationStatus::Denied => Permission::Denied,
            _ => Permission::Allowed,
        });
    });
    center.getNotificationSettingsWithCompletionHandler(&block);
}

pub fn post(id: &str, title: &str, body: &str) {
    let Some(center) = center() else { return };
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(id), &content, None);
    center.addNotificationRequest_withCompletionHandler(&request, None);
}
