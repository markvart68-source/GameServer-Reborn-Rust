//! Modul 7 · Město hráče (land).
//!
//! Náhrada za `src/routes/mhRoutes/games/land.controller.js`.
//! Routy se mountují pod `/mh/games` (viz [`super::games_router`]).

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use prost::Message;

use super::common::{
    LAND_UPDATE_RESPONSE, authenticate, bad_token, blocking, internal_error, missing_token,
    not_found_mayhem, now_ms, protobuf_response, request_token, xml_error, xml_response,
};
use super::event::clear_events_file;
use crate::app::AppState;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/bg_gameserver_plugin/protoWholeLandToken/{mayhem_id}",
            post(create_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/checkToken/{mayhem_id}/protoWholeLandToken/",
            get(check_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/checkToken/{mayhem_id}/protoWholeLandToken",
            get(check_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/deleteToken/{mayhem_id}/protoWholeLandToken/",
            post(delete_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/deleteToken/{mayhem_id}/protoWholeLandToken",
            post(delete_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/protoland/{land_id}",
            get(get_land).post(save_land).put(save_land),
        )
}

/// POST protoWholeLandToken – vygeneruje nový WholeLandToken.
async fn create_whole_land_token(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let user = match authenticate(&state, &mayhem_id, &headers, false) {
            Ok(user) => user,
            Err(response) => return response,
        };
        // Tady hráč prokazuje identitu – sledujeme session jako originál.
        if let Some(user_id) = user.user_id {
            let hostname = headers
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("default-server");
            state.sessions.track_session(
                &user_id.to_string(),
                &mayhem_id,
                hostname,
                user.user_name.clone(),
            );
            if let Err(err) = state.db.update_last_played(&mayhem_id, now_ms()) {
                tracing::warn!(%err, mayhem_id, "LastPlayedTime se nepodařilo aktualizovat");
            }
        }
        let token = uuid::Uuid::new_v4().to_string();
        if let Err(err) = state.db.update_whole_land_token(&mayhem_id, &token) {
            tracing::error!(%err, mayhem_id, "uložení WholeLandToken selhalo");
            return internal_error();
        }
        protobuf_response(&data::WholeLandTokenResponse {
            token: Some(token),
            conflict: Some(false),
        })
    })
    .await
}

/// GET checkToken – vrátí aktuální WholeLandToken.
async fn check_whole_land_token(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let user = match authenticate(&state, &mayhem_id, &headers, false) {
            Ok(user) => user,
            Err(response) => return response,
        };
        protobuf_response(&data::WholeLandTokenResponse {
            token: user.whole_land_token,
            conflict: Some(false),
        })
    })
    .await
}

/// POST deleteToken – smaže WholeLandToken, pokud sedí s tělem požadavku.
/// Originál dekóduje tělo ještě před kontrolou tokenu hlavičky.
async fn delete_whole_land_token(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let request = match data::DeleteTokenRequest::decode(body.as_ref()) {
            Ok(request) => request,
            Err(err) => {
                tracing::warn!(%err, "DeleteTokenRequest nelze dekódovat");
                return internal_error();
            }
        };
        let user = match authenticate(&state, &mayhem_id, &headers, false) {
            Ok(user) => user,
            Err(response) => return response,
        };
        if request.token != user.whole_land_token {
            return protobuf_response(&data::DeleteTokenResponse {
                result: Some(false),
            });
        }
        if let Err(err) = state.db.update_whole_land_token(&mayhem_id, "") {
            tracing::error!(%err, mayhem_id, "smazání WholeLandToken selhalo");
            return internal_error();
        }
        protobuf_response(&data::DeleteTokenResponse { result: Some(true) })
    })
    .await
}

/// GET protoland – vlastní město, nebo město přijatého přítele.
async fn get_land(
    State(state): State<AppState>,
    AxumPath(land_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let Some(token) = request_token(&headers) else {
            return missing_token();
        };
        // Identifikace žadatele podle tokenu (chyba se jen loguje).
        let requesting_mayhem_id = match state.db.user_by_access_token(&token) {
            Ok(Some(requester)) => {
                if let Some(user_id) = requester.user_id {
                    state.sessions.update_activity(&user_id.to_string());
                }
                requester.mayhem_id
            }
            Ok(None) => None,
            Err(err) => {
                tracing::error!(%err, "identifikace žadatele podle tokenu selhala");
                None
            }
        };

        let owner = match state.db.user_by_mayhem_or_user_id(&land_id) {
            Ok(Some(owner)) => owner,
            // Originál pro neexistujícího uživatele vrací prázdný land.
            Ok(None) => {
                return protobuf_response(&data::LandMessage {
                    id: Some(land_id),
                    ..Default::default()
                });
            }
            Err(err) => {
                tracing::error!(%err, land_id, "dotaz na vlastníka landu selhal");
                return internal_error();
            }
        };
        let owner_mayhem_id = owner.mayhem_id.clone().unwrap_or_else(|| land_id.clone());
        let is_own_land = owner.user_access_token.as_deref() == Some(token.as_str());

        let is_friend = if !is_own_land {
            match &requesting_mayhem_id {
                Some(requester) => state
                    .db
                    .is_accepted_friend(requester, &owner_mayhem_id)
                    .unwrap_or_else(|err| {
                        tracing::error!(%err, "kontrola přátelství selhala");
                        false
                    }),
                None => false,
            }
        } else {
            false
        };

        if !is_own_land && !is_friend {
            // Překlep „AcessToken“ je i v originálu této routy.
            return super::common::bad_token_typo();
        }

        let Some(save_path) = owner.land_save_path.filter(|p| !p.is_empty()) else {
            return land_not_found();
        };
        let bytes = match state
            .town_cache
            .read(&owner_mayhem_id, Path::new(&save_path))
        {
            Ok(bytes) if !bytes.is_empty() => bytes,
            _ => return land_not_found(),
        };
        let mut land = match data::LandMessage::decode(&bytes[..]) {
            Ok(land) => land,
            Err(err) => {
                tracing::error!(%err, land_id, "uložený LandMessage nelze dekódovat");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        land.id = Some(land_id);

        // Návštěva přítele: zaznamenej ji (modul 20) a doplň seznam
        // návštěvníků z .events souboru a FriendVisits tabulky.
        if !is_own_land && is_friend {
            if let Some(visitor_id) = &requesting_mayhem_id {
                crate::friend_visits::record_friend_visit(&state.db, visitor_id, &owner_mayhem_id);
                if let Ok(Some(visitor)) = state.db.user_by_mayhem_id(visitor_id)
                    && let Some(user_id) = visitor.user_id
                {
                    state
                        .sessions
                        .set_visiting_friend(&user_id.to_string(), &owner_mayhem_id);
                }
            }
            land.friend_list_data = visitor_friend_list(&state, &owner_mayhem_id);
            // Souhrn akcí přátel z DB/.events (allFriendActionsCount).
            let summary = crate::friend_visits::get_friend_actions_summary(
                &state.db,
                &state.config.data_directory,
                &owner_mayhem_id,
            );
            if summary.total_actions > 0 {
                land.all_friend_actions_count = Some(data::land_message::FriendActionCount {
                    time: Some(summary.last_action_time),
                    count: Some(summary.total_actions as i32),
                    ..Default::default()
                });
            }
        }
        protobuf_response(&land)
    })
    .await
}

fn land_not_found() -> Response {
    xml_error(
        StatusCode::NOT_FOUND,
        404,
        "NO_SUCH_RESOURCE",
        "LAND_NOT_FOUND",
    )
}

fn visitor_friend_list(
    state: &AppState,
    owner_mayhem_id: &str,
) -> Vec<data::land_message::FriendListData> {
    let path = state
        .config
        .data_directory
        .join(owner_mayhem_id)
        .join(format!("{owner_mayhem_id}.events"));
    let events = match std::fs::read(&path) {
        Ok(bytes) => match data::EventsMessage::decode(&bytes[..]) {
            Ok(events) => events,
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "events soubor nelze dekódovat");
                data::EventsMessage::default()
            }
        },
        Err(_) => data::EventsMessage::default(),
    };
    let mut visitors: Vec<String> = Vec::new();
    // Návštěvníci z FriendVisits (modul 20) i z .events souboru.
    for visit in crate::friend_visits::get_friend_visitors(&state.db, owner_mayhem_id, 50) {
        if !visitors.contains(&visit.visitor_mayhem_id) {
            visitors.push(visit.visitor_mayhem_id);
        }
    }
    for event in events.event {
        if let Some(from) = event.from_player_id
            && !visitors.contains(&from)
        {
            visitors.push(from);
        }
    }
    visitors
        .into_iter()
        .map(|visitor_id| data::land_message::FriendListData {
            header: Some(data::land_message::EntityHeader { id: Some(0) }),
            friend_id: Some(visitor_id),
            hide_in_map: Some(false),
            has_been_visited: Some(true),
            is_origin: Some(false),
        })
        .collect()
}

/// POST/PUT protoland – uloží raw LandMessage (originál obsah nevaliduje
/// ani neověřuje WholeLandToken).
async fn save_land(
    State(state): State<AppState>,
    AxumPath(land_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let Some(token) = request_token(&headers) else {
            return missing_token();
        };
        let user = match state.db.user_by_mayhem_id(&land_id) {
            Ok(Some(user)) => user,
            Ok(None) => return not_found_mayhem(),
            Err(err) => {
                tracing::error!(%err, land_id, "dotaz na uživatele selhal");
                return internal_error();
            }
        };
        if user.user_access_token.as_deref() != Some(token.as_str()) {
            return bad_token();
        }

        let save_path: PathBuf = match user.land_save_path.filter(|p| !p.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => {
                let path = state
                    .config
                    .data_directory
                    .join(&land_id)
                    .join(format!("{land_id}.land"));
                if let Err(err) = state
                    .db
                    .update_land_save_path(&land_id, &path.to_string_lossy())
                {
                    tracing::error!(%err, land_id, "uložení LandSavePath selhalo");
                    return internal_error();
                }
                path
            }
        };

        // Originál vytváří adresář hráče bez recursive; tady recursive,
        // aby čerstvá instalace bez data/ nespadla (vědomá odchylka).
        let player_dir = state.config.data_directory.join(&land_id);
        if let Err(err) = std::fs::create_dir_all(&player_dir) {
            tracing::error!(%err, dir = %player_dir.display(), "nelze vytvořit adresář hráče");
            return internal_error();
        }
        if let Some(parent) = save_path.parent().filter(|p| !p.as_os_str().is_empty())
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            tracing::error!(%err, dir = %parent.display(), "nelze vytvořit adresář landu");
            return internal_error();
        }
        if let Err(err) = std::fs::write(&save_path, &body) {
            tracing::error!(%err, path = %save_path.display(), "zápis landu selhal");
            return internal_error();
        }
        // Write-through: disk je zapsaný, cache drží stejné bajty.
        state.town_cache.store(&land_id, &save_path, &body);
        clear_events_file(&state.config.data_directory, &land_id);
        xml_response(LAND_UPDATE_RESPONSE)
    })
    .await
}

/// Cesta k land souboru hráče podle konvence originálu.
pub fn default_land_path(data_directory: &Path, mayhem_id: &str) -> PathBuf {
    data_directory
        .join(mayhem_id)
        .join(format!("{mayhem_id}.land"))
}
