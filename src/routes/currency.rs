//! Modul 10 · Měna a odměny (donuty).
//!
//! Náhrada za `src/routes/mhRoutes/games/currency.controller.js`.
//! Odchylky od originálu (vědomé opravy bugů):
//! - GET i extraLandUpdate používají `starting_donuts` (originál v GET
//!   četl neexistující `initialDonutAmount`, tedy `undefined` → 0).
//! - extraLandUpdate čte/píše přes právě odvozenou cestu (originál přes
//!   starou prázdnou `CurrencySavePath` a spadl na 500).
//! - Adresář hráče se při inicializaci měny vytváří (originál spadl).

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use prost::Message;

use super::common::{
    authenticate, blocking, internal_error, now_ms, protobuf_bytes, protobuf_response,
};
use crate::app::AppState;
use crate::proto::data;

/// Konstanta `createdAt` z originálu.
const CURRENCY_CREATED_AT: i64 = 1_715_911_362;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/bg_gameserver_plugin/protocurrency/{land_id}",
            get(get_currency),
        )
        .route(
            "/bg_gameserver_plugin/extraLandUpdate/{land_id}/protoland/",
            post(extra_land_update),
        )
        .route(
            "/bg_gameserver_plugin/extraLandUpdate/{land_id}/protoland",
            post(extra_land_update),
        )
}

fn default_currency_path(data_directory: &Path, land_id: &str) -> PathBuf {
    data_directory
        .join(land_id)
        .join(format!("{land_id}.currency"))
}

/// Zajistí existenci měnového souboru s počáteční částkou.
fn ensure_currency_file(
    land_id: &str,
    save_path: &Path,
    starting_amount: i64,
) -> std::io::Result<()> {
    if let Ok(metadata) = std::fs::metadata(save_path)
        && metadata.len() > 0
    {
        return Ok(());
    }
    if let Some(parent) = save_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let amount = starting_amount.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let message = data::CurrencyData {
        id: Some(land_id.to_owned()),
        vc_total_purchased: Some(0),
        vc_total_awarded: Some(amount),
        vc_balance: Some(amount),
        created_at: Some(CURRENCY_CREATED_AT),
        updated_at: Some(now_ms()),
        unverified: None,
    };
    std::fs::write(save_path, message.encode_to_vec())
}

/// Vyřeší cestu k měnovému souboru a případně ji uloží do DB.
fn resolve_currency_path(
    state: &AppState,
    land_id: &str,
    stored: Option<String>,
) -> Result<PathBuf, Response> {
    match stored.filter(|p| !p.is_empty()) {
        Some(path) => Ok(PathBuf::from(path)),
        None => {
            let path = default_currency_path(&state.config.data_directory, land_id);
            state
                .db
                .update_currency_save_path(land_id, &path.to_string_lossy())
                .map_err(|err| {
                    tracing::error!(%err, land_id, "uložení CurrencySavePath selhalo");
                    internal_error()
                })?;
            Ok(path)
        }
    }
}

/// GET protocurrency – raw bajty měnového souboru.
async fn get_currency(
    State(state): State<AppState>,
    AxumPath(land_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        // Překlep „AcessToken“ jako v originálu této routy.
        let user = match authenticate(&state, &land_id, &headers, true) {
            Ok(user) => user,
            Err(response) => return response,
        };
        let save_path = match resolve_currency_path(&state, &land_id, user.currency_save_path) {
            Ok(path) => path,
            Err(response) => return response,
        };
        if let Err(err) = ensure_currency_file(&land_id, &save_path, state.config.starting_donuts) {
            tracing::error!(%err, path = %save_path.display(), "inicializace měny selhala");
            return internal_error();
        }
        match std::fs::read(&save_path) {
            Ok(bytes) => protobuf_bytes(bytes),
            Err(err) => {
                tracing::error!(%err, path = %save_path.display(), "čtení měny selhalo");
                internal_error()
            }
        }
    })
    .await
}

/// POST extraLandUpdate – přičte donut delty z ExtraLandMessage.
async fn extra_land_update(
    State(state): State<AppState>,
    AxumPath(land_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let user = match authenticate(&state, &land_id, &headers, true) {
            Ok(user) => user,
            Err(response) => return response,
        };
        // WholeLandToken se jako v originálu neověřuje (jen log při neshodě).
        if let Some(whole_land_token) = headers
            .get("land-update-token")
            .and_then(|v| v.to_str().ok())
            && user.whole_land_token.as_deref() != Some(whole_land_token)
        {
            tracing::debug!(
                land_id,
                "WholeLandToken nesouhlasí, pokračuji jako originál"
            );
        }

        let save_path = match resolve_currency_path(&state, &land_id, user.currency_save_path) {
            Ok(path) => path,
            Err(response) => return response,
        };
        if let Err(err) = ensure_currency_file(&land_id, &save_path, state.config.starting_donuts) {
            tracing::error!(%err, path = %save_path.display(), "inicializace měny selhala");
            return internal_error();
        }

        let message = match data::ExtraLandMessage::decode(body.as_ref()) {
            Ok(message) => message,
            Err(err) => {
                tracing::warn!(%err, land_id, "ExtraLandMessage nelze dekódovat");
                return internal_error();
            }
        };
        let currency_bytes = match std::fs::read(&save_path) {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::error!(%err, path = %save_path.display(), "čtení měny selhalo");
                return internal_error();
            }
        };
        let currency = match data::CurrencyData::decode(currency_bytes.as_slice()) {
            Ok(currency) => currency,
            Err(err) => {
                tracing::error!(%err, land_id, "CurrencyData nelze dekódovat");
                return internal_error();
            }
        };

        let donut_delta: i64 = message
            .currency_delta
            .iter()
            .map(|delta| i64::from(delta.amount.unwrap_or(0)))
            .sum();
        let processed: Vec<data::extra_land_message::CurrencyDelta> = message
            .currency_delta
            .iter()
            .map(|delta| data::extra_land_message::CurrencyDelta {
                id: delta.id,
                ..Default::default()
            })
            .collect();

        // Jako originál: vcBalance := nový vcTotalAwarded.
        let new_total = i64::from(currency.vc_total_awarded.unwrap_or(0)) + donut_delta;
        let new_total_i32 = new_total.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let updated = data::CurrencyData {
            id: currency.id,
            vc_total_purchased: currency.vc_total_purchased,
            vc_total_awarded: Some(new_total_i32),
            vc_balance: Some(new_total_i32),
            created_at: Some(CURRENCY_CREATED_AT),
            updated_at: Some(now_ms()),
            unverified: None,
        };
        if let Err(err) = std::fs::write(&save_path, updated.encode_to_vec()) {
            tracing::error!(%err, path = %save_path.display(), "zápis měny selhal");
            return internal_error();
        }
        if let Some(user_id) = user.user_id {
            state.sessions.update_activity(&user_id.to_string());
        }

        protobuf_response(&data::ExtraLandResponse {
            processed_currency_delta: processed,
            processed_event: Vec::new(),
            received_event: Vec::new(),
            community_goal: Vec::new(),
        })
    })
    .await
}
