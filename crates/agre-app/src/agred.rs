//! Starting, stopping and asking agred, over its local HTTP API.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use agre_core::api::{Device, Pairing};
use agre_core::{Session, paths};
use anyhow::Context;

pub const PORT: u16 = 7878;

/// What agred reports when it answers.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub away: bool,
    pub sessions: Vec<Session>,
    pub devices: Vec<Device>,
}

/// The agred this app started, if any. An agred started elsewhere (a terminal, `agre service`)
/// is watched but left alone.
#[derive(Default)]
pub struct Daemon {
    child: Option<Child>,
}

impl Daemon {
    pub fn owns_running(&mut self) -> bool {
        match &mut self.child {
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                _ => {
                    self.child = None;
                    false
                }
            },
            None => false,
        }
    }

    pub fn start(&mut self) -> anyhow::Result<()> {
        if self.owns_running() || is_up() {
            return Ok(());
        }
        let exe = find_agred().context("cannot find agred next to agre.app or on PATH")?;
        std::fs::create_dir_all(paths::agre_home())?;
        let log = OpenOptions::new().create(true).append(true).open(paths::agre_home().join("agred.log"))?;
        let child = Command::new(&exe)
            .args(["--port", &PORT.to_string()])
            .env("PATH", search_path())
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .with_context(|| format!("cannot start {}", exe.display()))?;
        self.child = Some(child);
        Ok(())
    }

    /// Stops the agred this app started; waits a moment for it to clean up.
    pub fn stop(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        // SAFETY: kill only sends a signal to our own child process.
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// agred bundled in agre.app first, then the usual install places.
fn find_agred() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("agred")));
    beside.into_iter().chain(std::env::split_paths(&search_path()).map(|dir| dir.join("agred"))).find(|path| path.is_file())
}

/// Apps opened from Finder get a bare PATH; agred needs to find `tailscale`.
fn search_path() -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        if !dirs.iter().any(|d| d == std::path::Path::new(extra)) {
            dirs.push(extra.into());
        }
    }
    dirs.push(paths::home().join(".cargo/bin"));
    std::env::join_paths(dirs).unwrap_or_default()
}

pub fn is_up() -> bool {
    request("GET", "/api/status", None).is_some()
}

pub fn snapshot() -> Option<Snapshot> {
    let status: serde_json::Value = serde_json::from_str(&request("GET", "/api/status", None)?).ok()?;
    let sessions = serde_json::from_str(&request("GET", "/api/sessions", None)?).ok()?;
    let devices = request("GET", "/api/devices", None).and_then(|body| serde_json::from_str(&body).ok()).unwrap_or_default();
    Some(Snapshot { away: status.get("away").and_then(serde_json::Value::as_bool).unwrap_or(false), sessions, devices })
}

/// A one-time pairing link, or agred's reason for not making one.
pub fn pair() -> Result<Pairing, String> {
    match call("POST", "/api/pair", Some("")) {
        Some((200..=299, body)) => serde_json::from_str(&body).map_err(|e| format!("unexpected answer from agred: {e}")),
        Some((_, body)) => Err(body),
        None => Err("agred is not running".to_owned()),
    }
}

pub fn revoke(id: i64) -> bool {
    request("DELETE", &format!("/api/devices/{id}"), None).is_some()
}

pub fn set_away(away: bool) -> bool {
    request("POST", "/api/away", Some(&serde_json::json!({ "away": away }).to_string())).is_some()
}

pub fn url() -> String {
    format!("http://127.0.0.1:{PORT}")
}

/// The body of a 2xx answer.
fn request(method: &str, path: &str, body: Option<&str>) -> Option<String> {
    call(method, path, body).and_then(|(code, body)| (200..300).contains(&code).then_some(body))
}

/// A minimal HTTP/1.1 request to agred on localhost: the status code and body.
fn call(method: &str, path: &str, body: Option<&str>) -> Option<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], PORT));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(300)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let body = body.unwrap_or("");
    let origin = url();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nOrigin: {origin}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let (head, body) = response.split_once("\r\n\r\n")?;
    let code = head.split_whitespace().nth(1)?.parse().ok()?;
    Some((code, body.to_owned()))
}
