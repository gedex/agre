//! agred's state line in the menu: a small colored dot before the text. muda can't style a title,
//! and menu item images may be hidden by the system, so this sets the item's attributed title.

use std::ffi::c_void;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSBaselineOffsetAttributeName, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSMenu};
use objc2_foundation::{NSAttributedString, NSDictionary, NSMutableAttributedString, NSNumber, NSString};

#[derive(Debug, Clone, Copy)]
pub enum Dot {
    Running,
    Starting,
    Stopped,
}

/// Sets the title of item `index` of `menu` (an `NSMenu` from muda's `ns_menu()`).
pub fn set(menu: *mut c_void, index: isize, dot: Dot, text: &str) {
    if menu.is_null() {
        return;
    }
    // SAFETY: muda hands out the NSMenu it owns; the tray keeps that menu alive for the app's life.
    let menu: &NSMenu = unsafe { &*(menu as *const NSMenu) };
    let Some(item) = menu.itemAtIndex(index) else { return };
    let color = match dot {
        Dot::Running => NSColor::systemGreenColor(),
        Dot::Starting => NSColor::systemOrangeColor(),
        Dot::Stopped => NSColor::systemGrayColor(),
    };
    let dot_attrs = attrs(color, NSFont::systemFontOfSize(9.0), 1.5);
    let text_attrs = attrs(NSColor::disabledControlTextColor(), NSFont::menuFontOfSize(0.0), 0.0);
    let title = NSMutableAttributedString::new();
    // SAFETY: plain strings with attribute dictionaries of the documented value types.
    unsafe {
        title.appendAttributedString(&NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str("●"), Some(&dot_attrs)));
        title.appendAttributedString(&NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(&format!("  {text}")),
            Some(&text_attrs),
        ));
    }
    item.setAttributedTitle(Some(&title));
}

fn attrs(color: Retained<NSColor>, font: Retained<NSFont>, baseline: f64) -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: the attribute name statics are AppKit constants.
    let keys = unsafe { [NSForegroundColorAttributeName, NSFontAttributeName, NSBaselineOffsetAttributeName] };
    let values: [Retained<AnyObject>; 3] = [color.into(), font.into(), NSNumber::new_f64(baseline).into()];
    NSDictionary::from_retained_objects(&keys, &values)
}
