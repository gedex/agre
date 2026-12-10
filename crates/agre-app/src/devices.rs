//! The Devices submenu: paired devices, removing one, and pairing another.

use agre_core::api::Device;
use tray_icon::menu::{IsMenuItem, MenuId, MenuItem, PredefinedMenuItem, Submenu};

pub struct DevicesMenu {
    pub submenu: Submenu,
    pub pair: MenuItem,
    empty: MenuItem,
    rows: Vec<Row>,
}

struct Row {
    device: Device,
    seen: MenuItem,
    remove: MenuItem,
    submenu: Submenu,
}

impl DevicesMenu {
    pub fn new() -> Self {
        let menu = DevicesMenu {
            submenu: Submenu::new("Devices", false),
            pair: MenuItem::new("Pair a device…", true, None),
            empty: MenuItem::new("No devices yet", false, None),
            rows: Vec::new(),
        };
        menu.rebuild();
        menu
    }

    pub fn update(&mut self, devices: &[Device], now_ms: u64) {
        let same = devices.len() == self.rows.len()
            && devices.iter().zip(&self.rows).all(|(d, r)| d.id == r.device.id && d.name == r.device.name);
        if !same {
            self.rows = devices
                .iter()
                .map(|d| {
                    let seen = MenuItem::new("", false, None);
                    let remove = MenuItem::new("Remove…", true, None);
                    let submenu = Submenu::new(&d.name, true);
                    let _ = submenu.append_items(&[&seen, &PredefinedMenuItem::separator(), &remove]);
                    Row { device: d.clone(), seen, remove, submenu }
                })
                .collect();
            self.rebuild();
        }
        for (row, device) in self.rows.iter_mut().zip(devices) {
            row.device = device.clone();
            row.seen.set_text(format!("Last seen {}", ago(device.last_seen_ms, now_ms)));
        }
    }

    /// The device whose Remove… item this is.
    pub fn removing(&self, id: &MenuId) -> Option<&Device> {
        self.rows.iter().find(|r| r.remove.id() == id).map(|r| &r.device)
    }

    fn rebuild(&self) {
        while self.submenu.remove_at(0).is_some() {}
        let mut items: Vec<&dyn IsMenuItem> = self.rows.iter().map(|r| &r.submenu as &dyn IsMenuItem).collect();
        if items.is_empty() {
            items.push(&self.empty);
        }
        let separator = PredefinedMenuItem::separator();
        items.push(&separator);
        items.push(&self.pair);
        let _ = self.submenu.append_items(&items);
    }
}

pub fn ago(then_ms: u64, now_ms: u64) -> String {
    let minutes = now_ms.saturating_sub(then_ms) / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        1440..2880 => "yesterday".to_owned(),
        _ => format!("{} days ago", minutes / 1440),
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn ago_reads_naturally() {
        let (now, min) = (100 * 86_400_000, 60_000);
        for (then, expected) in [
            (now + 5_000, "just now"),
            (now - 59_000, "just now"),
            (now - 5 * min, "5 min ago"),
            (now - 90 * min, "1 h ago"),
            (now - 30 * 60 * min, "yesterday"),
            (now - 3 * 1440 * min, "3 days ago"),
        ] {
            assert_eq!(ago(then, now), expected);
        }
    }
}
