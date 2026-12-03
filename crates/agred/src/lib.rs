//! agred, agre's daemon: tracks agent sessions from hook events and serves the UI and API.

mod asks;
mod auth;
mod ingest;
mod recap;
mod runs;
mod store;
mod web;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use agre_core::{FeedItem, HookEvent, ServerMessage, Session, paths};
use anyhow::{Context, bail};
use clap::Parser;
use tokio::net::{TcpListener, UnixListener, UnixStream};
use tokio::sync::broadcast;

use store::Store;

#[derive(Parser)]
#[command(name = "agred", version, about = "agre's daemon: tracks agent sessions and serves the UI on localhost")]
struct Args {
    /// Port for the web UI and API on 127.0.0.1.
    #[arg(long, default_value_t = 7878)]
    port: u16,
    /// How long a request waits for a device in away mode. Keep it under the hooks' timeout
    /// (600 s by default) so the agent falls back to its own prompt instead of timing out.
    #[arg(long, default_value_t = 540)]
    hold_secs: u64,
    /// The name devices use to reach agred; found from Tailscale when not given.
    #[arg(long)]
    remote_host: Option<String>,
}

pub struct AppState {
    pub store: Store,
    pub updates: broadcast::Sender<ServerMessage>,
    /// Host headers for requests made on this computer.
    pub local_hosts: Vec<String>,
    /// `host[:port]` devices reach through `tailscale serve`; refreshed when pairing unless pinned.
    remote_host: std::sync::RwLock<Option<String>>,
    remote_pinned: bool,
    port: u16,
    pub away: AtomicBool,
    pub asks: asks::Asks,
    pub pairings: auth::Pairings,
    pub hold: Duration,
    pub runs: runs::Runs,
}

const AWAY_SETTING: &str = "away";
/// Recent sessions scanned at start to find each run's latest one.
const RUN_SEED_LIMIT: usize = 500;

impl AppState {
    pub fn remote_host(&self) -> Option<String> {
        self.remote_host.read().unwrap().clone()
    }

    /// Looks up Tailscale again, in case `tailscale serve` changed since agred started.
    pub fn refresh_remote_host(&self) -> Option<String> {
        if !self.remote_pinned {
            *self.remote_host.write().unwrap() = auth::tailnet_host(self.port);
        }
        self.remote_host()
    }

    /// Records an event, broadcasts what changed, and returns the changed feed items.
    pub fn ingest(&self, event: &HookEvent) -> Vec<FeedItem> {
        match self.store.record(event) {
            Ok(Some((session, items))) => {
                let key = session.key();
                if let Some(previous) = event.run_id().and_then(|run| self.runs.note(run, &key)) {
                    self.broadcast_session(&previous);
                }
                self.send_session(session);
                for item in &items {
                    let _ = self.updates.send(ServerMessage::Feed { key: key.clone(), item: item.clone() });
                }
                items
            }
            Ok(None) => Vec::new(),
            Err(error) => {
                eprintln!("agred: cannot record event: {error:#}");
                Vec::new()
            }
        }
    }

    pub fn is_away(&self) -> bool {
        self.away.load(Ordering::SeqCst)
    }

    /// Turning away mode off hands every waiting request back to the agent's own prompt.
    pub fn set_away(&self, away: bool) -> anyhow::Result<()> {
        self.store.set_setting(AWAY_SETTING, if away { "1" } else { "0" })?;
        self.away.store(away, Ordering::SeqCst);
        let _ = self.updates.send(ServerMessage::Away { away });
        if !away {
            self.asks.release_all();
        }
        Ok(())
    }

    /// Sessions as clients see them: with `attached` filled in.
    pub fn sessions(&self, limit: usize) -> anyhow::Result<Vec<Session>> {
        let mut sessions = self.store.sessions(limit)?;
        for session in &mut sessions {
            session.attached = self.runs.is_attached(session);
        }
        Ok(sessions)
    }

    pub fn session(&self, key: &str) -> Option<Session> {
        let mut session = self.store.session(key).ok().flatten()?;
        session.attached = self.runs.is_attached(&session);
        Some(session)
    }

    pub fn broadcast_session(&self, key: &str) {
        if let Some(session) = self.session(key) {
            let _ = self.updates.send(ServerMessage::Session { session });
        }
    }

    fn send_session(&self, mut session: Session) {
        session.attached = self.runs.is_attached(&session);
        let _ = self.updates.send(ServerMessage::Session { session });
    }

    pub fn broadcast_asks(&self) {
        let _ = self.updates.send(ServerMessage::Asks { asks: self.asks.list() });
    }

    pub fn add_recap(&self, key: &str, text: &str) {
        match self.store.add_recap(key, agre_core::event::now_ms(), text) {
            Ok(item) => {
                let _ = self.updates.send(ServerMessage::Feed { key: key.to_owned(), item });
            }
            Err(error) => eprintln!("agred: cannot record recap: {error:#}"),
        }
    }
}

/// The `agred` command. Shipped as a binary of the `agre` package, so one install brings both.
pub fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(serve())
}

async fn serve() -> anyhow::Result<()> {
    let args = Args::parse();
    let home = paths::agre_home();
    std::fs::create_dir_all(&home)?;
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;

    let unix = bind_socket().await?;
    let tcp = TcpListener::bind(("127.0.0.1", args.port))
        .await
        .with_context(|| format!("cannot listen on 127.0.0.1:{}", args.port))?;

    let store = Store::open(&paths::database())?;
    let away = store.setting(AWAY_SETTING)?.as_deref() == Some("1");
    let runs = runs::Runs::default();
    runs.seed(&store.sessions(RUN_SEED_LIMIT)?);
    let state = Arc::new(AppState {
        store,
        updates: broadcast::channel(256).0,
        local_hosts: vec![format!("127.0.0.1:{}", args.port), format!("localhost:{}", args.port)],
        remote_pinned: args.remote_host.is_some(),
        remote_host: std::sync::RwLock::new(args.remote_host.or_else(|| auth::tailnet_host(args.port))),
        port: args.port,
        away: AtomicBool::new(away),
        asks: asks::Asks::default(),
        pairings: auth::Pairings::default(),
        hold: Duration::from_secs(args.hold_secs),
        runs,
    });

    tokio::spawn(ingest::serve(unix, state.clone()));
    recap::spawn(state.clone());
    println!("agred: http://127.0.0.1:{}", args.port);
    match state.remote_host() {
        Some(host) => println!("agred: devices reach https://{host} once `tailscale serve` proxies to port {}", args.port),
        None => println!("agred: Tailscale not found; pairing other devices is off"),
    }
    axum::serve(tcp, web::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    let _ = std::fs::remove_file(paths::socket());
    Ok(())
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut term) = signal(SignalKind::terminate()) else {
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

/// Binds the hook socket with owner-only permissions, replacing a stale socket file.
async fn bind_socket() -> anyhow::Result<UnixListener> {
    let path = paths::socket();
    if path.exists() {
        if UnixStream::connect(&path).await.is_ok() {
            bail!("another agred is already running ({})", path.display());
        }
        std::fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path).with_context(|| format!("cannot bind {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}
