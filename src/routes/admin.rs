//! Modul 12 · Admin herní akce.
//!
//! Náhrada za `src/routes/mhRoutes/games/admin.controller.js`.
//! Od Fáze 4 chráněno admin přihlášením (session cookie z admin
//! dashboardu, případně hlavička `x-admin-key`); originál tyto
//! routy nechával bez autentizace.

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use prost::Message;

use super::common::{OK_RESOURCES_XML, blocking, xml_response};
use super::dashboard::{admin_actor, admin_unauthorized, audit, is_admin};
use crate::app::AppState;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/admin/resetTimers/{mayhem_id}", post(reset_timers))
        .route("/admin/inspectLand/{mayhem_id}", get(inspect_land))
}

/// Vrací (cesta k landu, kanonické mayhemId vlastníka) –
/// parametr routy může být i userId, cache se ale klíčuje
/// mayhemId jako všude jinde.
fn land_save_path(state: &AppState, mayhem_id: &str) -> Result<Option<(String, String)>, Response> {
    match state.db.user_by_mayhem_or_user_id(mayhem_id) {
        Ok(Some(user)) => Ok(user
            .land_save_path
            .filter(|p| !p.is_empty())
            .map(|path| (path, user.mayhem_id.unwrap_or_else(|| mayhem_id.to_owned())))),
        Ok(None) => Ok(None),
        Err(err) => {
            tracing::error!(%err, mayhem_id, "dotaz na land cestu selhal");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response())
        }
    }
}

/// Reset denních friend timerů v land souboru hráče (sdílené
/// jednotlivou admin routou a hromadnou akcí v dashboardu).
/// `replace_corrupt`: poškozený land se nahradí minimálním jako
/// v originálu (jednotlivá routa); hromadná akce ho radši
/// nahlásí jako chybu a soubor nepřepíše.
pub fn reset_timers_file(
    state: &AppState,
    save_path: &str,
    mayhem_id: &str,
    replace_corrupt: bool,
) -> Result<(), String> {
    let bytes = state
        .town_cache
        .read(mayhem_id, std::path::Path::new(save_path))
        .map_err(|err| format!("nelze přečíst land: {err}"))?;
    let mut land = match data::LandMessage::decode(&bytes[..]) {
        Ok(land) => land,
        Err(err) if replace_corrupt => {
            tracing::warn!(%err, mayhem_id, "LandMessage nelze dekódovat, vytvářím minimální");
            data::LandMessage {
                id: Some(mayhem_id.to_owned()),
                ..Default::default()
            }
        }
        Err(err) => return Err(format!("land nelze dekódovat: {err}")),
    };

    land.custom_friend_action_data.clear();
    for limit in &mut land.action_limit_data {
        limit.time = Some(0);
    }
    if let Some(friend_data) = &mut land.friend_data {
        friend_data.last_played_time = Some(0);
    }
    if let Some(count) = &mut land.all_friend_actions_count {
        count.time = Some(0);
        count.count = Some(0);
    }
    land.friend_list_data.clear();
    land.friend_list_data_is_created_and_saved = Some(false);

    let encoded = land.encode_to_vec();
    std::fs::write(save_path, &encoded).map_err(|err| format!("nelze zapsat land: {err}"))?;
    // Write-through do cache (disk už je zapsaný).
    state
        .town_cache
        .store(mayhem_id, std::path::Path::new(save_path), &encoded);
    Ok(())
}

/// POST admin/resetTimers – reset denních friend timerů v land souboru.
async fn reset_timers(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    blocking(move || {
        let (save_path, owner_mayhem_id) = match land_save_path(&state, &mayhem_id) {
            Ok(Some(found)) => found,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No saved land for that user").into_response();
            }
            Err(response) => return response,
        };
        // Jako originál: poškozený land se nahradí minimálním.
        if let Err(err) = reset_timers_file(&state, &save_path, &owner_mayhem_id, true) {
            tracing::error!(%err, path = save_path, "reset timerů selhal");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Failed to reset timers").into_response();
        }
        tracing::info!(mayhem_id, "friend timery resetovány");
        audit(
            &state,
            &actor,
            "user_reset_timers",
            &format!("mayhemId={mayhem_id}"),
        );
        xml_response(OK_RESOURCES_XML)
    })
    .await
}

/// GET admin/inspectLand – JSON náhled uloženého LandMessage.
async fn inspect_land(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        let (save_path, owner_mayhem_id) = match land_save_path(&state, &mayhem_id) {
            Ok(Some(found)) => found,
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(serde_json::json!({"error": "No saved land for that user"})),
                )
                    .into_response();
            }
            Err(response) => return response,
        };
        let bytes = match state
            .town_cache
            .read(&owner_mayhem_id, std::path::Path::new(&save_path))
        {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::error!(%err, path = save_path, "čtení landu selhalo");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({"error": "Failed to read land file"})),
                )
                    .into_response();
            }
        };
        // Ověř, že jde o platný LandMessage (jako decode v originálu).
        if let Err(err) = data::LandMessage::decode(&bytes[..]) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({
                    "error": "Failed to decode LandMessage",
                    "detail": err.to_string(),
                })),
            )
                .into_response();
        }
        let full = match crate::proto::land_message_to_json(&bytes) {
            Ok(full) => full,
            Err(detail) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({
                        "error": "Failed to decode LandMessage",
                        "detail": detail,
                    })),
                )
                    .into_response();
            }
        };

        let mut output = serde_json::Map::new();
        for key in [
            "id",
            "friendData",
            "friendListData",
            "allFriendActionsCount",
            "friendListDataIsCreatedAndSaved",
        ] {
            if let Some(value) = full.get(key) {
                output.insert(key.to_owned(), value.clone());
            }
        }
        // numSavedFriends je v InnerLandData, ne na LandMessage (originál
        // ho četl z neexistujícího pole, takže v JSON chyběl).
        for key in ["customFriendActionData", "timerData"] {
            if let Some(value) = full.get(key)
                && value.as_array().is_some_and(|a| !a.is_empty())
            {
                output.insert(key.to_owned(), value.clone());
            }
        }
        if let Some(update_time) = full
            .get("innerLandData")
            .and_then(|inner| inner.get("updateTime"))
        {
            output.insert("innerLandUpdateTime".to_owned(), update_time.clone());
        }
        if let Some(user_data) = full.get("userData") {
            let mut subset = serde_json::Map::new();
            for key in ["lastBonusCollection", "lastBonus"] {
                if let Some(value) = user_data.get(key) {
                    subset.insert(key.to_owned(), value.clone());
                }
            }
            // Další pole originálu (lastVandalismFeedPosted, creationTime,
            // updateTime, numSavedFriends) žijí v InnerLandData.
            if let Some(inner) = full.get("innerLandData") {
                for key in [
                    "lastVandalismFeedPosted",
                    "lastStealBuildingFeedPosted",
                    "creationTime",
                    "updateTime",
                    "numSavedFriends",
                ] {
                    if let Some(value) = inner.get(key) {
                        subset.insert(key.to_owned(), value.clone());
                    }
                }
            }
            output.insert("userData".to_owned(), serde_json::Value::Object(subset));
        }
        output.insert("full".to_owned(), full);
        axum::Json(serde_json::Value::Object(output)).into_response()
    })
    .await
}
