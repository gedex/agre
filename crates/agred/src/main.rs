mod ingest;
mod recap;
mod store;
mod web;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use agre_core::{HookEvent, ServerMessage, paths};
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
}

pub struct AppState {
    pub store: Store,
    pub updates: broadcast::Sender<ServerMessage>,
    pub allowed_hosts: Vec<String>,
}

impl AppState {
    pub fn ingest(&self, event: &HookEvent) {
        match self.store.record(event) {
            Ok(Some((session, items))) => {
                let key = session.key();
                let _ = self.updates.send(ServerMessage::Session { session });
                for item in items {
                    let _ = self.updates.send(ServerMessage::Feed { key: key.clone(), item });
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("agred: cannot record event: {error:#}"),
        }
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let home = paths::agre_home();
    std::fs::create_dir_all(&home)?;
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;

    let unix = bind_socket().await?;
    let tcp = TcpListener::bind(("127.0.0.1", args.port))
        .await
        .with_context(|| format!("cannot listen on 127.0.0.1:{}", args.port))?;

    let state = Arc::new(AppState {
        store: Store::open(&paths::database())?,
        updates: broadcast::channel(256).0,
        allowed_hosts: vec![format!("127.0.0.1:{}", args.port), format!("localhost:{}", args.port)],
    });

    tokio::spawn(ingest::serve(unix, state.clone()));
    recap::spawn(state.clone());
    println!("agred: http://127.0.0.1:{}", args.port);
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
