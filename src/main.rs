//! Vstupní bod serveru – náhrada za `src/index.js` originálu.
//!
//! Start: načti konfiguraci → inicializuj logování → otevři databázi →
//! spusť axum server s graceful shutdown (Ctrl-C / SIGTERM) a periodické
//! čištění prošlých sessions.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use gameserver_reborn::app::{AppState, service};
use gameserver_reborn::config::Config;
use gameserver_reborn::db::Database;
use gameserver_reborn::session::{CLEANUP_INTERVAL, SessionManager};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config_path = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.toml"));
    let config = Config::load_or_create(&config_path)
        .with_context(|| format!("konfigurace {}", config_path.display()))?;

    init_logging(config.verbose);

    let db_path = config.database_path();
    let db = Database::open(&db_path).with_context(|| format!("databáze {}", db_path.display()))?;
    tracing::info!(
        path = %db_path.display(),
        journal_mode = %db.journal_mode().unwrap_or_else(|_| "?".to_owned()),
        users = db.user_count().unwrap_or(-1),
        "databáze připravena"
    );

    let sessions = Arc::new(SessionManager::default());
    spawn_session_cleanup(Arc::clone(&sessions));

    let addr: SocketAddr = format!("{}:{}", config.ip, config.listen_port)
        .parse()
        .with_context(|| format!("neplatná adresa {}:{}", config.ip, config.listen_port))?;
    let state = AppState::new(config, db, sessions).with_config_path(config_path);

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("nelze naslouchat na {addr}"))?;
    tracing::info!(%addr, version = env!("CARGO_PKG_VERSION"), "server naslouchá");

    axum::serve(listener, tower::make::Shared::new(service(state)))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP server skončil chybou")?;
    tracing::info!("server ukončen");
    Ok(())
}

/// Strukturované logování (náhrada za pino): úroveň z `RUST_LOG`,
/// jinak debug při `verbose`, jinak info. `GSR_LOG_FORMAT=json` přepne
/// na JSON výstup jako pino v produkci.
fn init_logging(verbose: bool) {
    let default_level = if verbose { "debug" } else { "info" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if std::env::var("GSR_LOG_FORMAT").is_ok_and(|v| v.eq_ignore_ascii_case("json")) {
        builder.json().init();
    } else {
        builder.compact().init();
    }
}

fn spawn_session_cleanup(sessions: Arc<SessionManager>) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(CLEANUP_INTERVAL);
        loop {
            interval.tick().await;
            let removed = sessions.cleanup_expired();
            if removed > 0 {
                tracing::debug!(removed, "odstraněny prošlé sessions");
            }
        }
    });
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("nelze nainstalovat Ctrl-C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("nelze nainstalovat SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => tracing::info!("přijat Ctrl-C, ukončuji"),
        () = terminate => tracing::info!("přijat SIGTERM, ukončuji"),
    }
}
