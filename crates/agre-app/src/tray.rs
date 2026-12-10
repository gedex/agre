//! The menu bar icon and the status line under it.

use agre_core::{Session, SessionState};
use tray_icon::Icon;

/// Sessions quiet for longer than this don't count: an agent that never reported stopping
/// shouldn't keep the icon lit.
const RECENT_MS: u64 = 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub needs_you: usize,
    pub working: usize,
}

impl Counts {
    pub fn of(sessions: &[Session], now_ms: u64) -> Self {
        let recent = |s: &&Session| now_ms.saturating_sub(s.updated_ms) < RECENT_MS;
        let count = |state| sessions.iter().filter(recent).filter(|s| s.state == state).count();
        Counts { needs_you: count(SessionState::Waiting), working: count(SessionState::Running) }
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.needs_you > 0 {
            parts.push(format!("{} need{} you", self.needs_you, if self.needs_you == 1 { "s" } else { "" }));
        }
        if self.working > 0 {
            parts.push(format!("{} working", self.working));
        }
        if parts.is_empty() { "Nothing running".to_owned() } else { parts.join(", ") }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Stopped,
    Quiet,
    Working,
    NeedsYou,
}

impl Look {
    pub fn of(running: bool, counts: Counts) -> Self {
        match (running, counts) {
            (false, _) => Look::Stopped,
            (true, c) if c.needs_you > 0 => Look::NeedsYou,
            (true, c) if c.working > 0 => Look::Working,
            _ => Look::Quiet,
        }
    }
}

const SIZE: u32 = 36;
/// Samples per pixel side, for smooth edges.
const SAMPLES: u32 = 4;

/// A template image (black on clear; macOS tints it) of a speech bubble: crossed out when agred
/// is stopped, empty when quiet, with three dots while agents work, filled with "!" when
/// something needs you.
pub fn icon(look: Look) -> Icon {
    Icon::from_rgba(pixels(look), SIZE, SIZE).expect("icon size matches its buffer")
}

fn pixels(look: Look) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut alpha = 0.0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    alpha += coverage(look, px, py);
                }
            }
            rgba.extend_from_slice(&[0, 0, 0, (alpha / (SAMPLES * SAMPLES) as f32 * 255.0) as u8]);
        }
    }
    rgba
}

fn coverage(look: Look, x: f32, y: f32) -> f32 {
    let on = |b: bool| if b { 1.0 } else { 0.0 };
    match look {
        Look::Stopped => {
            let slash = near_segment(x, y, (5.0, 4.0), (31.0, 32.0), 1.6);
            let gap = near_segment(x, y, (5.0, 4.0), (31.0, 32.0), 3.6);
            if slash {
                1.0
            } else {
                on(outline(x, y) && !gap) * 0.5
            }
        }
        Look::Quiet => on(outline(x, y)),
        Look::Working => on(outline(x, y) || dots(x, y)),
        Look::NeedsYou => on(bubble(x, y) && !bang(x, y)),
    }
}

/// A rounded body with a tail at the bottom left.
fn bubble(x: f32, y: f32) -> bool {
    rounded_rect(x, y, (3.0, 5.0), (33.0, 26.0), 7.0) || in_triangle(x, y, (8.0, 24.0), (17.0, 24.0), (6.5, 32.0))
}

/// The bubble's edge, 3 px wide.
fn outline(x: f32, y: f32) -> bool {
    const W: f32 = 3.0;
    const D: f32 = W * std::f32::consts::FRAC_1_SQRT_2;
    let interior = [(W, 0.0), (-W, 0.0), (0.0, W), (0.0, -W), (D, D), (D, -D), (-D, D), (-D, -D)]
        .iter()
        .all(|(dx, dy)| bubble(x + dx, y + dy));
    bubble(x, y) && !interior
}

fn dots(x: f32, y: f32) -> bool {
    [11.0, 18.0, 25.0].iter().any(|cx| (x - cx).powi(2) + (y - 15.5).powi(2) < 2.4_f32.powi(2))
}

fn bang(x: f32, y: f32) -> bool {
    let stem = rounded_rect(x, y, (16.4, 9.0), (19.6, 18.0), 1.6);
    let point = (x - 18.0).powi(2) + (y - 21.8).powi(2) < 1.9_f32.powi(2);
    stem || point
}

fn rounded_rect(x: f32, y: f32, (x0, y0): (f32, f32), (x1, y1): (f32, f32), r: f32) -> bool {
    let cx = x.clamp(x0 + r, x1 - r);
    let cy = y.clamp(y0 + r, y1 - r);
    (x0..=x1).contains(&x) && (y0..=y1).contains(&y) && (x - cx).powi(2) + (y - cy).powi(2) <= r * r
}

fn in_triangle(x: f32, y: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let side = |p: (f32, f32), q: (f32, f32)| (q.0 - p.0) * (y - p.1) - (q.1 - p.1) * (x - p.0);
    let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
    !((d1 < 0.0 || d2 < 0.0 || d3 < 0.0) && (d1 > 0.0 || d2 > 0.0 || d3 > 0.0))
}

fn near_segment(x: f32, y: f32, a: (f32, f32), b: (f32, f32), half_width: f32) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (x - a.0 - t * dx).powi(2) + (y - a.1 - t * dy).powi(2) <= half_width * half_width
}

#[cfg(test)]
mod tests {
    use super::*;
    use agre_core::{HookEvent, Tool};

    #[test]
    fn counts_summary_and_look() {
        let now = 10 * RECENT_MS;
        let base = Session::new(&HookEvent::from_payload(Tool::Claude, serde_json::json!({"hook_event_name": "SessionStart", "session_id": "s"}))).unwrap();
        let session = |state, age: u64| Session { state, updated_ms: now - age, ..base.clone() };
        let counts = Counts::of(
            &[
                session(SessionState::Waiting, 0),
                session(SessionState::Waiting, RECENT_MS + 1),
                session(SessionState::Running, 1000),
                session(SessionState::Idle, 0),
            ],
            now,
        );
        assert_eq!(counts, Counts { needs_you: 1, working: 1 });
        assert_eq!(counts.summary(), "1 needs you, 1 working");
        assert_eq!(Counts { needs_you: 2, working: 0 }.summary(), "2 need you");
        assert_eq!(Counts::default().summary(), "Nothing running");
        assert_eq!(Look::of(false, counts), Look::Stopped);
        assert_eq!(Look::of(true, counts), Look::NeedsYou);
        assert_eq!(Look::of(true, Counts { needs_you: 0, working: 3 }), Look::Working);
        assert_eq!(Look::of(true, Counts::default()), Look::Quiet);
    }

    /// `cargo test -p agre-app draw_icons -- --ignored --nocapture` prints each icon.
    #[test]
    #[ignore]
    fn draw_icons() {
        for look in [Look::Stopped, Look::Quiet, Look::Working, Look::NeedsYou] {
            println!("{look:?}");
            for row in pixels(look).chunks((SIZE * 4) as usize) {
                let line: String = row.chunks(4).map(|p| match p[3] { 0..=40 => ' ', 41..=160 => '+', _ => '#' }).collect();
                println!("{line}");
            }
        }
    }
}
