//! Herní routy Fáze 2 · Herní API (moduly 7–16).
//!
//! Mountování kopíruje `src/routes/routes.js` originálu:
//! - `/mh/games` – land, friends, invitations, currency, event,
//!   admin, tracking, lobby/time, protoClientConfig
//! - `/mh/gameplayconfig`, `/mh/users`, `/mh/userstats`,
//!   `/mh/clienttelemetry`
//! - `/friends` a `/2/users` – friends + invitations (duplicitní mount)
//! - `/director/api`, `/user/api`, `/tracking/api`
//!
//! Autentizace herních rout je ověření `UserAccessToken` z hlaviček
//! jako v originálu; vydávání tokenů řeší connect (Fáze 3).

pub mod admin;
pub mod avatar;
pub mod common;
pub mod connect;
pub mod currency;
pub mod dashboard;
pub mod dashboard_api;
pub mod dashboard_ui;
pub mod dlc;
pub mod event;
pub mod friends;
pub mod gameplay;
pub mod identity;
pub mod invitations;
pub mod land;
pub mod platform;
pub mod telemetry;
pub mod userdash;
pub mod users;

use std::sync::atomic::Ordering;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::app::AppState;

/// Limit protobuf těl jako `raw({limit: "52428800"})` originálu (50 MiB).
const PROTOBUF_BODY_LIMIT: usize = 52_428_800;

/// Router pod `/mh/games` (game.index.js).
pub fn games_router() -> Router<AppState> {
    Router::new()
        .route("/lobby/time", get(lobby_time))
        .route(
            "/bg_gameserver_plugin/protoClientConfig/",
            get(gameplay::client_config),
        )
        .route(
            "/bg_gameserver_plugin/protoClientConfig",
            get(gameplay::client_config),
        )
        // Admin před friends jako v originálu (kvůli catch-all routám).
        .merge(admin::router())
        .merge(event::router())
        .merge(land::router())
        .merge(currency::router())
        .merge(friends::router())
        .merge(telemetry::games_router())
        .merge(invitations::router())
        .layer(DefaultBodyLimit::max(PROTOBUF_BODY_LIMIT))
}

/// Friends + invitations pro mounty `/friends` a `/2/users`.
pub fn friends_router() -> Router<AppState> {
    Router::new()
        .merge(friends::router())
        .merge(invitations::router())
        .layer(DefaultBodyLimit::max(PROTOBUF_BODY_LIMIT))
}

/// Všechny routy Fáze 2 a 3 (+ DLC podle konfigurace).
pub fn router(config: &crate::config::Config) -> Router<AppState> {
    Router::new()
        .nest("/mh/games", games_router())
        .nest("/mh/gameplayconfig", gameplay::router())
        .nest("/mh/users", users::router())
        .nest("/mh/userstats", users::userstats_router())
        .nest("/mh/clienttelemetry", telemetry::client_telemetry_router())
        .nest("/friends", friends_router())
        .nest("/2/users", friends_router())
        .nest("/director/api", platform::director_router())
        .nest("/user/api", platform::user_router())
        .nest("/tracking/api", telemetry::tracking_api_router())
        // Fáze 3: /probe, /connect/* a /proxy/identity/*
        .merge(connect::router())
        .nest("/proxy/identity", identity::router())
        // Fáze 4: admin a user dashboardy (s bezpečnostními
        // hlavičkami; herní API je nemá, aby se nerozbil klient)
        .nest(
            "/dashboard",
            dashboard::router().layer(from_fn(security_headers)),
        )
        .nest(
            "/userdash",
            userdash::router().layer(from_fn(security_headers)),
        )
        // Fáze 5: DLC soubory (local_dlc_folder, výchozí /dlc)
        .merge(dlc::router(config))
        // Avatary hráčů (GET /avatar/<mayhemId> + catch-all
        // pro herního klienta, viz routes::avatar)
        .merge(avatar::router())
}

/// GET /mh/games/lobby/time – herní čas (event) jako XML.
async fn lobby_time(State(state): State<AppState>) -> Response {
    // Pojistka plánovače: naplánovaný event se zapne/vypne
    // podle času i bez zásahu admina (kontrola max. 1×/10 s).
    crate::event_schedule::reconcile_throttled(&state);
    let lobby = state.lobby_time.load(Ordering::Relaxed);
    let timestamp = if lobby == 0 { common::now_ms() } else { lobby };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, common::XML),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Time><epochMilliseconds>{timestamp}</epochMilliseconds></Time>"
        ),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_admin;
#[cfg(test)]
mod tests_auth;
#[cfg(test)]
mod tests_dashboard;
#[cfg(test)]
mod tests_ops;
#[cfg(test)]
mod tests_players;
#[cfg(test)]
mod tests_roles;
#[cfg(test)]
mod tests_security;

/// Bezpečnostní hlavičky dashboardů (admin + user).
///
/// CSP je vynucená (ne report-only), ale šablony používají
/// inline skripty, inline styly i inline event handlery
/// (`onclick=` apod.), takže `script-src`/`style-src` musí
/// povolit `'unsafe-inline'` – jinak by dashboard přestal
/// fungovat. I tak politika zakazuje externí zdroje,
/// vkládání do cizího rámu (clickjacking), `<object>`,
/// cizí `base` a odesílání formulářů mimo server. Obrázky
/// jsou jen vlastní (`/avatar/…`, assety) a `data:` (QR/
/// náhledy), SSE i fetch jdou na stejný origin
/// (`connect-src 'self'`). Až se inline skripty přesunou do
/// souborů, půjde `'unsafe-inline'` ze `script-src` odebrat.
async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let values: [(&str, &str); 5] = [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), payment=()",
        ),
        (
            "content-security-policy",
            "default-src 'self'; script-src 'self' 'unsafe-inline'; \
             style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
             connect-src 'self'; font-src 'self' data:; \
             object-src 'none'; base-uri 'self'; \
             form-action 'self'; frame-ancestors 'none'",
        ),
    ];
    for (name, value) in values {
        headers.insert(
            axum::http::HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    response
}
