//! Modul 21 · Admin dashboard.
//!
//! Náhrada za `src/routes/dashboardRoutes/dashboard.controller.js`
//! a Pug šablony `views/admin-dashboard` (askama šablony v
//! `templates/dashboard/`). Cesty jsou kompatibilní: `/dashboard`,
//! `/dashboard/{event,users,players,savefiles,backups,config,logs}`,
//! `POST /dashboard/login|logout`, assety pod `/dashboard/assets/`.
//!
//! Zabezpečení oproti originálu: cookie po přihlášení neobsahuje
//! samotný `admin_key`, ale náhodný server-side session token
//! (HttpOnly, SameSite=Strict, platnost 48 h). Klíč se porovnává
//! v konstantním čase. Pro API klienty zůstává kompatibilita:
//! hlavička `x-admin-key` nebo původní cookie `adminKey` se
//! správným klíčem se také přijímá.

use std::time::{Duration, Instant};

use askama::Template;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use rand::RngExt;
use serde::Deserialize;

use crate::app::AppState;

pub const ADMIN_SESSION_COOKIE: &str = "adminSession";
const ADMIN_SESSION_TTL: Duration = Duration::from_secs(48 * 3600);

/// Porovnání v konstantním čase (délka se prozradí, obsah ne).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Hodnota cookie podle jména z hlavičky `Cookie`.
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=')
            && key == name
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

fn admin_key_matches(state: &AppState, candidate: &str) -> bool {
    !state.config.admin_key.is_empty()
        && constant_time_eq(candidate.as_bytes(), state.config.admin_key.as_bytes())
}

/// Je požadavek od přihlášeného admina? Session cookie z loginu,
/// případně kompatibilně `x-admin-key` hlavička / `adminKey` cookie.
pub fn is_admin(state: &AppState, headers: &HeaderMap) -> bool {
    if let Some(session) = cookie_value(headers, ADMIN_SESSION_COOKIE) {
        let mut sessions = state
            .admin_sessions
            .lock()
            .expect("admin sessions mutex je otrávený");
        sessions.retain(|_, created| created.elapsed() < ADMIN_SESSION_TTL);
        if sessions.contains_key(&session) {
            return true;
        }
    }
    if let Some(key) = headers.get("x-admin-key").and_then(|v| v.to_str().ok())
        && admin_key_matches(state, key)
    {
        return true;
    }
    if let Some(key) = cookie_value(headers, "adminKey")
        && admin_key_matches(state, &key)
    {
        return true;
    }
    false
}

/// 401 odpověď admin API ve formátu originálu.
pub fn admin_unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "Invalid or Empty Key").into_response()
}

fn render<T: Template>(template: T) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            tracing::error!(%err, "render dashboard šablony selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "dashboard/login.html")]
struct LoginPage;

#[derive(Template)]
#[template(path = "dashboard/general.html")]
struct GeneralPage;

#[derive(Template)]
#[template(path = "dashboard/event.html")]
struct EventPage;

#[derive(Template)]
#[template(path = "dashboard/users.html")]
struct UsersPage;

#[derive(Template)]
#[template(path = "dashboard/players.html")]
struct PlayersPage;

#[derive(Template)]
#[template(path = "dashboard/savefiles.html")]
struct SavefilesPage;

#[derive(Template)]
#[template(path = "dashboard/backups.html")]
struct BackupsPage;

#[derive(Template)]
#[template(path = "dashboard/config.html")]
struct ConfigPage;

#[derive(Template)]
#[template(path = "dashboard/logs.html")]
struct LogsPage;

/// Stránka jen pro admina; bez přihlášení login (jako originál).
fn admin_page<T: Template>(state: &AppState, headers: &HeaderMap, page: T) -> Response {
    if is_admin(state, headers) {
        render(page)
    } else {
        render(LoginPage)
    }
}

macro_rules! page_handler {
    ($name:ident, $page:expr) => {
        async fn $name(State(state): State<AppState>, headers: HeaderMap) -> Response {
            admin_page(&state, &headers, $page)
        }
    };
}

page_handler!(general, GeneralPage);
page_handler!(event, EventPage);
page_handler!(users, UsersPage);
page_handler!(players, PlayersPage);
page_handler!(savefiles, SavefilesPage);
page_handler!(backups, BackupsPage);
page_handler!(config_page, ConfigPage);
page_handler!(logs, LogsPage);

#[derive(Deserialize)]
struct LoginBody {
    key: Option<String>,
}

async fn login(State(state): State<AppState>, body: axum::body::Bytes) -> Response {
    let parsed: Option<LoginBody> = serde_json::from_slice(&body).ok();
    let key = parsed.and_then(|b| b.key).unwrap_or_default();
    if !admin_key_matches(&state, &key) {
        return (StatusCode::UNAUTHORIZED, "Invalid Key").into_response();
    }
    let token_bytes: [u8; 32] = rand::rng().random();
    let token: String = token_bytes.iter().map(|b| format!("{b:02x}")).collect();
    state
        .admin_sessions
        .lock()
        .expect("admin sessions mutex je otrávený")
        .insert(token.clone(), Instant::now());
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "{ADMIN_SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
                ADMIN_SESSION_TTL.as_secs()
            ),
        )],
        "Valid Key",
    )
        .into_response()
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(session) = cookie_value(&headers, ADMIN_SESSION_COOKIE) {
        state
            .admin_sessions
            .lock()
            .expect("admin sessions mutex je otrávený")
            .remove(&session);
    }
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!("{ADMIN_SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"),
        )],
        "Logged you out",
    )
        .into_response()
}

fn asset(content_type: &'static str, body: &'static [u8]) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(general))
        .route("/event", get(event))
        .route("/users", get(users))
        .route("/players", get(players))
        .route("/savefiles", get(savefiles))
        .route("/backups", get(backups))
        .route("/config", get(config_page))
        .route("/logs", get(logs))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route(
            "/assets/dashboard.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_bytes!("../../assets/dashboard.css"),
                )
            }),
        )
        .route(
            "/assets/userdash.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_bytes!("../../assets/userdash.css"),
                )
            }),
        )
        .route(
            "/assets/events.json",
            get(|| async {
                asset(
                    "application/json",
                    include_bytes!("../../assets/events.json"),
                )
            }),
        )
        .route(
            "/assets/userdash.jpg",
            // Obrázek je uložený jako base64 text (assets/userdash.jpg.b64),
            // aby šel nahrát přes textový snapshot push na GitHub.
            get(|| async {
                use base64::Engine;
                static JPG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
                let bytes = JPG.get_or_init(|| {
                    let encoded: String = include_str!("../../assets/userdash.jpg.b64")
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .unwrap_or_default()
                });
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "image/jpeg"),
                        (header::CACHE_CONTROL, "public, max-age=3600"),
                    ],
                    bytes.clone(),
                )
                    .into_response()
            }),
        )
        .nest("/api", super::dashboard_api::router())
}
