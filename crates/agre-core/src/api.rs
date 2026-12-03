//! Shapes of agred's HTTP API that are not part of the live update stream.

use serde::{Deserialize, Serialize};

/// What this client may do, and agred's current mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// True on the computer running agred; only it can pair and revoke devices.
    pub local: bool,
    pub away: bool,
    /// The tailnet name devices reach agred at, when Tailscale is available.
    pub remote_host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: i64,
    pub name: String,
    pub created_ms: u64,
    pub last_seen_ms: u64,
}

/// A one-time pairing link and its QR code as an SVG data URL.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pairing {
    pub url: String,
    pub qr: String,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AwayRequest {
    pub away: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptRequest {
    pub text: String,
}

/// Lines between `agre run` and agred on the Unix socket. `agre run` opens with `Hello`; agred
/// then sends `Input` or `Interrupt` whenever a device asks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunMessage {
    /// Named `runner` on the wire so it can never be mistaken for a hook event.
    #[serde(rename = "runner")]
    Hello { run_id: String },
    /// Text to submit as the next prompt.
    Input { text: String },
    /// Stop the current turn (Ctrl-C).
    Interrupt,
}
