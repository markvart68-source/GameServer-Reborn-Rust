//! HTTP vrstva na axum/tower – náhrada za Express část `src/index.js`.
//!
//! Fáze 1: kořenový a health endpoint, middleware (request-id,
//! tracing, komprese, CORS, normalizace dvojitých lomítek jako
//! v originálu) a kompatibilní 404 odpověď. Fáze 2 přidává herní
//! API routy ([`crate::routes`]) a server-status middleware.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::extract::{Request, State};
use axum::http::{StatusCode, Uri};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::TraceLayer;

use crate::config::Config;
use crate::db::Database;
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
    /// Přihlášení admin dashboardu: náhodný session token → čas vytvoření.
    /// Cookie tedy neobsahuje samotný admin_key jako v originálu.
    pub admin_sessions: Arc<Mutex<HashMap<String, Instant>>>,
}

impl AppState {
    pub fn new(config: Config, db: Database, sessions: Arc<SessionManager>) -> Self {
        Self {
            config: Arc::new(config),
            db: Arc::new(db),
            sessions,
            started_at: Instant::now(),
            lobby_time: Arc::new(AtomicI64::new(0)),
            running: Arc::new(AtomicBool::new(true)),
            config_path: Arc::new(PathBuf::from("config.toml")),
            admin_sessions: Arc::new(Mutex::new(HashMap::new())),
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
        .merge(crate::routes::router())
        .fallback(not_found)
        .layer(from_fn_with_state(state.clone(), server_status))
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

/// serverStatusMiddleware originálu: vypnutý server vrací 503 všude
/// kromě dashboardu (jinak by nešel znovu zapnout). Kořen a health
/// zůstávají dostupné jako v originálu (`/` je mimo routes router).
async fn server_status(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if !state.running.load(Ordering::Relaxed)
        && !path.starts_with("/dashboard")
        && path != "/"
        && path != "/health"
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::response::Html("<h1>503 Service Temporarily Unavailable</h1>"),
        )
            .into_response();
    }
    next.run(request).await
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
