//! Avatary hráčů: `GET /avatar/<mayhemId>`.
//!
//! Hráč bez vlastního obrázku dostane výchozí SVG s iniciálou,
//! takže hra ani dashboard nikdy neukážou rozbitý obrázek.
//! `GET /avatar/u/<username>` je varianta pro žebříček, kde se
//! MayhemId záměrně neposílá.
//!
//! Herní klient si avatary tahá z adresy, kterou mu server
//! přepíše v directions (`avatars.url`) a ClientConfig
//! (`OriginAvatarsUrl`) na `<server>/avatar` – viz
//! [`super::platform`] a [`super::gameplay`]. Přesný formát
//! cesty, jakou klient avatar vyžádá (Origin formát), zatím
//! neznáme; catch-all pod `/avatar/` proto každou neznámou
//! cestu zaloguje (info, včetně query) a pokusí se z ní
//! vytáhnout ID hráče. Při reálném testu s klientem tak
//! v konzoli/logu uvidíme formát a půjde doladit.
//!
//! Při `avatars_enabled = false` endpoint vrací 404 a adresy
//! pro klienta zůstávají původní EA Origin URL.

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use super::common::blocking;
use crate::app::AppState;
use crate::avatar;
use crate::db::UserRecord;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/avatar", get(avatar_root))
        .route("/avatar/{*rest}", get(avatar_catch_all))
}

/// Základní URL avatar služby pro herního klienta
/// (`<server>/avatar`), nebo `None`, když jsou avatary
/// vypnuté a má zůstat původní Origin adresa.
pub fn avatar_base_url(state: &AppState) -> Option<String> {
    state.config.avatars_enabled.then(|| {
        format!(
            "http://{}:{}/avatar",
            state.config.ip, state.config.listen_port
        )
    })
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response()
}

/// Obrázek hráče: nahraný soubor, jinak výchozí SVG s iniciálou.
fn serve_avatar(state: &AppState, user: Option<&UserRecord>) -> Response {
    if let Some(mayhem_id) = user.and_then(|u| u.mayhem_id.as_deref())
        && let Some((path, kind)) = avatar::existing_avatar(&state.config.data_directory, mayhem_id)
        && let Ok(bytes) = std::fs::read(&path)
    {
        return (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, kind.content_type()),
                // Krátká cache: po změně avataru se nový ukáže
                // nejpozději do 5 minut (dashboard si přidává
                // cache-buster, hra si cestu volí sama).
                (header::CACHE_CONTROL, "public, max-age=300"),
            ],
            bytes,
        )
            .into_response();
    }
    let username = user.and_then(|u| u.user_name.as_deref());
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        avatar::default_avatar_svg(username),
    )
        .into_response()
}

async fn avatar_root(State(state): State<AppState>) -> Response {
    if !state.config.avatars_enabled {
        return not_found();
    }
    serve_avatar(&state, None)
}

/// Odstraní příponu obrázku z posledního segmentu
/// (`3042....png` → `3042...`), klient ji může přidávat.
fn strip_image_extension(segment: &str) -> &str {
    for ext in [".png", ".jpg", ".jpeg", ".webp", ".svg"] {
        if let Some(stripped) = segment.strip_suffix(ext) {
            return stripped;
        }
    }
    segment
}

async fn avatar_catch_all(
    State(state): State<AppState>,
    AxumPath(rest): AxumPath<String>,
    uri: Uri,
) -> Response {
    if !state.config.avatars_enabled {
        return not_found();
    }
    let rest = rest.trim_matches('/').to_owned();
    // Známé tvary: <mayhemId>[.ext] a u/<username>.
    if let Some(username) = rest.strip_prefix("u/") {
        let username = strip_image_extension(username).to_owned();
        return blocking(move || {
            let user = state.db.user_by_username(&username).ok().flatten();
            serve_avatar(&state, user.as_ref())
        })
        .await;
    }
    if !rest.contains('/') {
        let id = strip_image_extension(&rest).to_owned();
        return blocking(move || {
            let user = state.db.user_by_mayhem_or_user_id(&id).ok().flatten();
            // I neznámé ID dostane výchozí obrázek, ne 404 –
            // hra pak neukazuje rozbitý obrázek.
            serve_avatar(&state, user.as_ref())
        })
        .await;
    }
    // Neznámý tvar cesty = nejspíš herní klient ve formátu
    // Origin avatar služby. Zaloguj přesnou cestu i query,
    // ať formát při reálném testu vidíme v konzoli/logu,
    // a zkus z ní vytáhnout ID hráče.
    let full = uri
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| uri.path().to_owned());
    tracing::info!(
        path = %full,
        "avatar: neznámý formát cesty (herní klient?), zkouším vytáhnout ID hráče"
    );
    blocking(move || {
        for candidate in avatar::id_candidates(&full) {
            if let Ok(Some(user)) = state.db.user_by_mayhem_or_user_id(&candidate) {
                return serve_avatar(&state, Some(&user));
            }
        }
        serve_avatar(&state, None)
    })
    .await
}
