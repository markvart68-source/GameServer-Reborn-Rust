//! HTTP vrstva na axum/tower – náhrada za Express část `src/index.js`.
//!
//! Fáze 1: kořenový a health endpoint, middleware (request-id,
//! tracing, komprese, CORS, normalizace dvojitých lomítek jako
//! v originálu) a kompatibilní 404 odpověď. Fáze 2 přidává herní
//! API routy ([`crate::routes`]) a server-status middleware.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::extract::{ConnectInfo, MatchedPath, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::TraceLayer;

use crate::backup::BackupManager;
use crate::config::Config;
use crate::db::Database;
use crate::file_cache::JsonCache;
use crate::session::SessionManager;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Arc<Database>,
    pub sessions: Arc<SessionManager>,
    pub started_at: Instant,
    /// Herní čas pro lobby/time; 0 = aktuální čas (global.lobbyTime).
    pub lobby_time: Arc<AtomicI64>,
    /// Stav serveru pro dashboard (global.running); false → 503 mimo dashboard.
    pub running: Arc<AtomicBool>,
    /// Cesta ke config souboru pro dashboard (čtení/úprava konfigurace).
    pub config_path: Arc<PathBuf>,
    /// Přihlášení admin dashboardu: náhodný session token →
    /// (čas vytvoření, e-mail admina pro audit log).
    /// Cookie tedy neobsahuje samotný admin_key jako v originálu.
    pub admin_sessions: Arc<Mutex<HashMap<String, (Instant, String)>>>,
    /// Čekající druhé kroky přihlášení (heslo OK, čeká se na
    /// TOTP kód): náhodný token → (e-mail, čas vytvoření).
    pub admin_pending_2fa: Arc<Mutex<HashMap<String, (String, Instant)>>>,
    /// Rate limiter neúspěšných přihlášení do dashboardu.
    pub login_rate_limiter: Arc<Mutex<crate::admin_auth::LoginRateLimiter>>,
    /// Rate limit herního API (na IP), viz [`crate::rate_limit`].
    pub game_rate_limiter: Arc<Mutex<crate::rate_limit::SlidingWindowLimiter>>,
    /// Rate limit odesílání ověřovacích kódů (na IP i e-mail).
    pub code_rate_limiter: Arc<Mutex<crate::rate_limit::SlidingWindowLimiter>>,
    /// Zálohy (Fáze 5, modul 24).
    pub backups: Arc<BackupManager>,
    /// Cache JSON konfigurací (Fáze 5, modul 25).
    pub file_cache: Arc<JsonCache>,
    /// Maintenance zámek: běžné požadavky drží read zámek,
    /// obnova zálohy write zámek, aby se data neměnila pod rukama.
    pub maintenance: Arc<tokio::sync::RwLock<()>>,
    /// Stav autoupdateru pro dashboard (dostupná verze, chyby).
    pub updater: crate::updater::SharedUpdater,
}

impl AppState {
    pub fn new(config: Config, db: Database, sessions: Arc<SessionManager>) -> Self {
        crate::metrics::handle();
        let backups = Arc::new(BackupManager::new(
            config.data_directory.clone(),
            config.backup_directory.clone(),
            config.max_backups,
            config.backup_interval_ms,
        ));
        let updater = Arc::new(crate::updater::UpdaterState::new(&config));
        Self {
            updater,
            config: Arc::new(config),
            db: Arc::new(db),
            sessions,
            started_at: Instant::now(),
            lobby_time: Arc::new(AtomicI64::new(0)),
            running: Arc::new(AtomicBool::new(true)),
            config_path: Arc::new(PathBuf::from("config.toml")),
            admin_sessions: Arc::new(Mutex::new(HashMap::new())),
            admin_pending_2fa: Arc::new(Mutex::new(HashMap::new())),
            login_rate_limiter: Arc::new(
                Mutex::new(crate::admin_auth::LoginRateLimiter::default()),
            ),
            game_rate_limiter: Arc::new(Mutex::new(
                crate::rate_limit::SlidingWindowLimiter::default(),
            )),
            code_rate_limiter: Arc::new(Mutex::new(
                crate::rate_limit::SlidingWindowLimiter::default(),
            )),
            backups,
            file_cache: Arc::new(JsonCache::default()),
            maintenance: Arc::new(tokio::sync::RwLock::new(())),
        }
    }

    pub fn with_config_path(mut self, path: PathBuf) -> Self {
        self.config_path = Arc::new(path);
        self
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/metrics", get(metrics_endpoint))
        .merge(crate::routes::router(&state.config))
        .fallback(not_found)
        .layer(from_fn_with_state(state.clone(), server_status))
        .layer(from_fn_with_state(state.clone(), rate_limit_middleware))
        .layer(from_fn_with_state(state.clone(), metrics_middleware))
        .layer(CompressionLayer::new())
        // Originál posílá Access-Control-Allow-Origin: * pro herní klient.
        .layer(CorsLayer::permissive())
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// Celá aplikace včetně normalizace URL, která musí proběhnout
/// ještě před routingem (jinak `//health` nespadne na žádnou routu).
pub type AppService = tower::util::BoxCloneSyncService<Request, Response, std::convert::Infallible>;

pub fn service(state: AppState) -> AppService {
    use tower::ServiceBuilder;
    use tower::util::BoxCloneSyncService;

    BoxCloneSyncService::new(
        ServiceBuilder::new()
            .layer(from_fn(normalize_double_slash))
            .service(router(state)),
    )
}

/// Rate limiting (viz [`crate::rate_limit`]): herní API na IP
/// a odesílání ověřovacích kódů na IP (e-mailový limit kódů
/// kontrolují až handlery po validaci). Dashboard, DLC,
/// health ani metriky se neomezují. Překročení → 429
/// s hlavičkou `Retry-After`.
async fn rate_limit_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let is_code =
        crate::rate_limit::is_code_send_path(path) && request.method() == axum::http::Method::POST;
    let is_game = crate::rate_limit::is_game_api_path(path);
    if is_code || is_game {
        let connect_info = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .copied();
        let ip = crate::rate_limit::client_ip(request.headers(), connect_info.as_ref());
        let retry_after = if is_code {
            let key = format!("code-ip:{ip}");
            state
                .code_rate_limiter
                .lock()
                .expect("code rate limiter mutex je otrávený")
                .check(
                    &key,
                    state.config.rate_limit_code_ip_per_10_minutes,
                    crate::rate_limit::CODE_WINDOW,
                )
        } else {
            let key = format!("game-ip:{ip}");
            state
                .game_rate_limiter
                .lock()
                .expect("game rate limiter mutex je otrávený")
                .check(
                    &key,
                    state.config.rate_limit_game_per_minute,
                    crate::rate_limit::GAME_WINDOW,
                )
        };
        if let Some(retry_after) = retry_after {
            tracing::warn!(%ip, path, "rate limit překročen, vracím 429");
            let retry_secs = retry_after.as_secs().max(1).to_string();
            // Tvar odpovědi podle endpointu: progreg/code čeká
            // JSON s message, ostatní prostý text.
            if path == "/proxy/identity/progreg/code" {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, retry_secs)],
                    Json(serde_json::json!({ "message": "Too many requests" })),
                )
                    .into_response();
            }
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_secs)],
                "Too many requests",
            )
                .into_response();
        }
    }
    next.run(request).await
}

/// serverStatusMiddleware originálu: vypnutý server vrací 503 všude
/// kromě dashboardu (jinak by nešel znovu zapnout). Kořen a health
/// zůstávají dostupné jako v originálu (`/` je mimo routes router).
async fn server_status(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    if !state.running.load(Ordering::Relaxed)
        && !path.starts_with("/dashboard")
        && path != "/"
        && path != "/health"
        && path != "/metrics"
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::response::Html("<h1>503 Service Temporarily Unavailable</h1>"),
        )
            .into_response();
    }
    // Obnova zálohy si bere write zámek sama; ostatní požadavky
    // drží read zámek po celou dobu zpracování.
    if path.ends_with("/backups/restore") {
        return next.run(request).await;
    }
    let _guard = state.maintenance.read().await;
    next.run(request).await
}

/// Prometheus metriky jako middleware originálu (modul 27).
/// Route label je šablona routy, ne konkrétní URL (kardinalita).
async fn metrics_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().to_string();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".to_owned());
    let started = Instant::now();
    let response = next.run(request).await;
    crate::metrics::record_http(
        &method,
        &route,
        response.status().as_u16(),
        started.elapsed().as_secs_f64() * 1000.0,
        state.sessions.active_player_count(),
    );
    response
}

/// GET /metrics – Prometheus text format. Standardně jen pro
/// admina (viz `metrics_require_admin`), originál byl veřejný.
async fn metrics_endpoint(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if state.config.metrics_require_admin && !crate::routes::dashboard::is_admin(&state, &headers) {
        return crate::routes::dashboard::admin_unauthorized();
    }
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        crate::metrics::render(state.started_at.elapsed().as_secs()),
    )
        .into_response()
}

/// Kompatibilní s originálem: `GET /` → `Hello, World!`
async fn root() -> &'static str {
    "Hello, World!"
}

/// Kompatibilní s originálem: neznámá cesta → `Do'h! Error 404`.
async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response()
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    uptime_secs: u64,
    database: &'static str,
    user_count: Option<i64>,
    active_sessions: usize,
}

async fn health(State(state): State<AppState>) -> Response {
    let db = Arc::clone(&state.db);
    // rusqlite je synchronní – databázové volání patří do spawn_blocking.
    let db_result = tokio::task::spawn_blocking(move || {
        db.ping()?;
        db.user_count()
    })
    .await;

    let (database, user_count, status_code) = match db_result {
        Ok(Ok(count)) => ("ok", Some(count), StatusCode::OK),
        Ok(Err(err)) => {
            tracing::error!(%err, "health check databáze selhal");
            ("error", None, StatusCode::SERVICE_UNAVAILABLE)
        }
        Err(err) => {
            tracing::error!(%err, "health check task selhal");
            ("error", None, StatusCode::SERVICE_UNAVAILABLE)
        }
    };

    let body = HealthResponse {
        status: if status_code == StatusCode::OK {
            "ok"
        } else {
            "degraded"
        },
        version: env!("CARGO_PKG_VERSION"),
        uptime_secs: state.started_at.elapsed().as_secs(),
        database,
        user_count,
        active_sessions: state.sessions.active_player_count(),
    };
    (status_code, Json(body)).into_response()
}

/// Originál přepisuje `//director` na `/director` – herní klient občas
/// posílá dvojité lomítko. Zachováváme stejné chování.
async fn normalize_double_slash(mut request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path.starts_with("//") {
        let normalized = format!("/{}", path.trim_start_matches('/'));
        let new_uri = match request.uri().query() {
            Some(query) => format!("{normalized}?{query}"),
            None => normalized,
        };
        if let Ok(uri) = new_uri.parse::<Uri>() {
            tracing::debug!(original = %request.uri(), normalized = %uri, "normalizována URL");
            *request.uri_mut() = uri;
        }
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use super::*;
    use crate::session::SessionManager;

    fn test_router() -> AppService {
        let state = AppState::new(
            Config::default(),
            Database::open_in_memory().unwrap(),
            Arc::new(SessionManager::default()),
        );
        service(state)
    }

    async fn body_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn root_matches_original() {
        let response = test_router()
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key("x-request-id"));
        assert_eq!(body_text(response).await, "Hello, World!");
    }

    #[tokio::test]
    async fn health_reports_database_and_sessions() {
        let response = test_router()
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["status"], "ok");
        assert_eq!(body["database"], "ok");
        assert_eq!(body["user_count"], 0);
        assert_eq!(body["active_sessions"], 0);
    }

    #[tokio::test]
    async fn unknown_route_and_double_slash() {
        let app = test_router();
        let response = app
            .clone()
            .oneshot(Request::get("/neexistuje").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_text(response).await, "Do'h! Error 404");

        let response = app
            .oneshot(Request::get("//health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
