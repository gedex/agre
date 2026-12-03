//! Device pairing and tokens. Paired devices hold a random token in a cookie; only its SHA-256 is
//! stored. Pairing codes live in memory, last two minutes and work once.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::http::{HeaderMap, header};
use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const COOKIE: &str = "agre_device";
pub const PAIRING_TTL_MS: u64 = 120_000;
/// A year; revoking the device is how access ends.
pub const COOKIE_MAX_AGE_SECS: u64 = 365 * 24 * 3600;

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the OS random source is available");
    hex(&buf)
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
pub struct Pairings {
    codes: Mutex<HashMap<String, u64>>,
}

impl Pairings {
    /// A new code and its expiry time.
    pub fn issue(&self, now: u64) -> (String, u64) {
        let code = random_hex(16);
        let expires = now + PAIRING_TTL_MS;
        let mut codes = self.codes.lock().expect("pairings mutex poisoned");
        codes.retain(|_, expiry| *expiry > now);
        codes.insert(code.clone(), expires);
        (code, expires)
    }

    /// Uses up a code; true when it was valid.
    pub fn redeem(&self, code: &str, now: u64) -> bool {
        let mut codes = self.codes.lock().expect("pairings mutex poisoned");
        codes.remove(code).is_some_and(|expiry| expiry > now)
    }
}

pub fn token_from_cookies(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('=').map(str::to_owned))
        .filter(|token| !token.is_empty())
}

pub fn session_cookie(token: &str) -> String {
    format!("{COOKIE}={token}; Path=/; Max-Age={COOKIE_MAX_AGE_SECS}; HttpOnly; Secure; SameSite=Lax")
}

/// A short label for a device, from its User-Agent.
pub fn device_name(headers: &HeaderMap) -> String {
    let agent = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let name = [("iPhone", "iPhone"), ("iPad", "iPad"), ("Android", "Android"), ("Macintosh", "Mac"), ("Windows", "Windows"), ("Linux", "Linux")]
        .iter()
        .find(|(needle, _)| agent.contains(needle))
        .map_or("Device", |(_, name)| name);
    name.to_owned()
}

/// A request that came through a proxy, such as `tailscale serve`, is never local.
pub fn forwarded(headers: &HeaderMap) -> bool {
    ["x-forwarded-for", "x-forwarded-host", "forwarded", "tailscale-user-login"].iter().any(|h| headers.contains_key(*h))
}

pub fn qr_data_url(text: &str) -> anyhow::Result<String> {
    use qrcode::render::svg;
    let svg = qrcode::QrCode::new(text.as_bytes())?
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg)))
}

/// This machine's MagicDNS name, e.g. `laptop.tail1234.ts.net`, when Tailscale is running.
/// The `host[:port]` devices use: the `tailscale serve` entry that proxies to `port`, else this
/// machine's tailnet name on 443.
pub fn tailnet_host(port: u16) -> Option<String> {
    ["tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"].iter().find_map(|cli| {
        let json = |args: &[&str]| -> Option<Value> {
            let out = std::process::Command::new(cli).args(args).output().ok()?;
            serde_json::from_slice(&out.stdout).ok()
        };
        let status = json(&["status", "--json", "--peers=false"])?;
        let name = status.get("Self")?.get("DNSName")?.as_str()?.trim_end_matches('.');
        if name.is_empty() {
            return None;
        }
        let served = json(&["serve", "status", "--json"]).and_then(|serve| served_host(&serve, name, port));
        Some(served.unwrap_or_else(|| name.to_owned()))
    })
}

/// Finds the `tailscale serve` web entry for `name` that proxies to this port on localhost.
fn served_host(serve: &Value, name: &str, port: u16) -> Option<String> {
    let targets = [format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}")];
    serve.get("Web")?.as_object()?.iter().find_map(|(host, web)| {
        let proxies = web.get("Handlers")?.as_object()?.values().any(|handler| {
            handler.get("Proxy").and_then(Value::as_str).is_some_and(|proxy| targets.iter().any(|t| t == proxy.trim_end_matches('/')))
        });
        let (served_name, served_port) = host.rsplit_once(':')?;
        (proxies && served_name == name).then(|| match served_port {
            "443" => served_name.to_owned(),
            _ => host.clone(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_serve_entry_for_this_port() {
        let name = "mac.tail1.ts.net";
        let serve = |host: &str, proxy: &str| serde_json::json!({"Web": {host: {"Handlers": {"/": {"Proxy": proxy}}}}});
        let cases = [
            (serve("mac.tail1.ts.net:8443", "http://127.0.0.1:7878"), Some("mac.tail1.ts.net:8443")),
            (serve("mac.tail1.ts.net:443", "http://localhost:7878"), Some("mac.tail1.ts.net")),
            (serve("mac.tail1.ts.net:443", "http://127.0.0.1:3000"), None),
            (serve("other.tail1.ts.net:443", "http://127.0.0.1:7878"), None),
            (serde_json::json!({}), None),
        ];
        for (status, expected) in cases {
            assert_eq!(served_host(&status, name, 7878).as_deref(), expected, "{status}");
        }
    }

    #[test]
    fn pairing_codes_work_once_and_expire() {
        let pairings = Pairings::default();
        let (code, expires) = pairings.issue(1_000);
        assert_eq!(expires, 1_000 + PAIRING_TTL_MS);
        assert!(!pairings.redeem("nope", 1_001));
        assert!(pairings.redeem(&code, 1_001));
        assert!(!pairings.redeem(&code, 1_002));
        let (late, _) = pairings.issue(1_000);
        assert!(!pairings.redeem(&late, 1_000 + PAIRING_TTL_MS));
    }

    #[test]
    fn reads_the_device_cookie() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "a=1; agre_device=abc; agre_devicex=no".parse().unwrap());
        assert_eq!(token_from_cookies(&headers).as_deref(), Some("abc"));
        headers.insert(header::COOKIE, "agre_device=".parse().unwrap());
        assert_eq!(token_from_cookies(&headers), None);
    }

    #[test]
    fn tokens_are_random_and_long() {
        let (a, b) = (random_hex(32), random_hex(32));
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }
}
