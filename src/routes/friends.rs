//! Modul 8 · Přátelé.
//!
//! Náhrada za `src/routes/mhRoutes/games/friends.controller.js`.
//! Router se mountuje pod `/mh/games`, `/friends` i `/2/users`
//! (stejně jako v routes.js originálu), proto obsahuje i alias
//! `/2/users/{userId}/friends`.

use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use prost::Message;
use serde_json::{Value, json};

use super::common::{blocking, iso8601_utc, now_secs, protobuf_response, request_token};
use crate::app::AppState;
use crate::db::FriendEntry;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{user_id}/friends", get(friends_list))
        .route("/2/users/{user_id}/friends", get(friends_list))
        .route(
            "/bg_gameserver_plugin/friendData/{service}",
            get(friend_data_list).post(send_friend_invite),
        )
        .route("/bg_gameserver_plugin/friendData", post(own_friend_data))
}

/// Formát položky seznamu přátel (formatFriendEntry originálu).
pub fn format_friend_entry(entry: &FriendEntry) -> Value {
    json!({
        "timestamp": entry.created_at * 1_000_000,
        "friendType": "OLD",
        "userId": entry.mayhem_id,
        "favorite": false,
        "dateTime": iso8601_utc(entry.created_at),
        "edgeAttribute": {"tags": {"invite_surface": "unknown"}},
        "userType": "NUCLEUS_USER",
        "displayName": entry.user_name,
        "personaId": entry.mayhem_id,
        "nickName": entry.user_name,
        "_friendType": "OLD",
    })
}

pub fn empty_page() -> Value {
    json!({"entries": [], "pagingInfo": {"size": 0, "offset": 0, "totalSize": 0}})
}

/// GET /{userId}/friends – přijatí přátelé se stránkováním.
/// Chyby originál tiše vrací jako prázdný seznam.
async fn friends_list(
    State(state): State<AppState>,
    AxumPath(user_id): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        // parseInt chování: nečíselná hodnota → výchozí.
        let start: i64 = query
            .get("start")
            .and_then(|v| v.parse().ok())
            .filter(|v| *v != 0)
            .unwrap_or(0);
        let count: i64 = query
            .get("count")
            .and_then(|v| v.parse().ok())
            .filter(|v| *v != 0)
            .unwrap_or(100)
            .min(100);

        let user = match state.db.user_by_mayhem_or_user_id(&user_id) {
            Ok(Some(user)) => user,
            _ => return axum::Json(empty_page()).into_response(),
        };
        let Some(owner_id) = user.mayhem_id else {
            return axum::Json(empty_page()).into_response();
        };
        let total = state.db.accepted_friends_count(&owner_id).unwrap_or(0);
        let entries = state
            .db
            .accepted_friends(&owner_id, start, count)
            .unwrap_or_default();
        let formatted: Vec<Value> = entries.iter().map(format_friend_entry).collect();
        axum::Json(json!({
            "entries": formatted,
            "pagingInfo": {
                "size": formatted.len(),
                "offset": start,
                "totalSize": total,
            }
        }))
        .into_response()
    })
    .await
}

fn load_friend_data(
    state: &AppState,
    mayhem_id: &str,
    land_save_path: Option<&str>,
) -> Option<data::land_message::FriendData> {
    let path = land_save_path.filter(|p| !p.is_empty())?;
    let bytes = state
        .town_cache
        .read(mayhem_id, std::path::Path::new(path))
        .ok()?;
    data::LandMessage::decode(&bytes[..]).ok()?.friend_data
}

/// GET friendData/{service} – FriendData přijatých přátel z jejich landů.
async fn friend_data_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let mut pairs = Vec::new();
        if let Some(token) = request_token(&headers)
            && let Ok(Some(owner)) = state.db.user_by_access_token(&token)
            && let Some(owner_id) = owner
                .mayhem_id
                .or_else(|| owner.user_id.map(|id| id.to_string()))
            && let Ok(friends) = state.db.accepted_friends_with_land(&owner_id)
        {
            for (friend_id, land_path) in friends {
                if let Some(friend_data) =
                    load_friend_data(&state, &friend_id, land_path.as_deref())
                {
                    pairs.push(data::get_friend_data_response::FriendDataPair {
                        friend_id: Some(friend_id),
                        friend_data: Some(friend_data),
                        error: None,
                        auth_service: Some(0),
                        external_id: None,
                    });
                }
            }
            if !pairs.is_empty() {
                tracing::info!(count = pairs.len(), "odesílám friendData klientovi (GET)");
            }
        }
        protobuf_response(&data::GetFriendDataResponse {
            friend_data: pairs,
            error: None,
        })
    })
    .await
}

/// POST friendData (bez service) – vlastní FriendData při prvním načtení.
async fn own_friend_data(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let empty = || {
            protobuf_response(&data::GetFriendDataResponse {
                friend_data: Vec::new(),
                error: None,
            })
        };
        let Some(token) = request_token(&headers) else {
            return empty();
        };
        let Ok(Some(owner)) = state.db.user_by_access_token(&token) else {
            return empty();
        };
        let Some(owner_id) = owner
            .mayhem_id
            .clone()
            .or_else(|| owner.user_id.map(|id| id.to_string()))
        else {
            return empty();
        };
        let friend_data = load_friend_data(&state, &owner_id, owner.land_save_path.as_deref());
        tracing::info!(user_id = owner_id, "odesílám vlastní friendData (POST)");
        protobuf_response(&data::GetFriendDataResponse {
            friend_data: vec![data::get_friend_data_response::FriendDataPair {
                friend_id: Some(owner_id),
                friend_data,
                error: None,
                auth_service: Some(0),
                external_id: None,
            }],
            error: None,
        })
    })
    .await
}

/// POST friendData/{service} – odeslání žádosti o přátelství (JSON tělo).
async fn send_friend_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let Some(token) = request_token(&headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "No auth token"})),
            )
                .into_response();
        };
        let owner = match state.db.user_by_access_token(&token) {
            Ok(Some(owner)) => owner,
            _ => {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error": "Invalid token"})),
                )
                    .into_response();
            }
        };
        let Some(from_id) = owner
            .mayhem_id
            .or_else(|| owner.user_id.map(|id| id.to_string()))
        else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response();
        };

        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let to_id = ["toId", "friendMayhemId", "targetId", "recipientId"]
            .iter()
            .find_map(|key| parsed.get(key))
            .and_then(|value| match value {
                Value::String(text) => text.parse::<i64>().ok().map(|_| text.clone()),
                Value::Number(number) => number.as_i64().map(|n| n.to_string()),
                _ => None,
            });
        let Some(to_id) = to_id else {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error": "Missing or invalid target friend ID"})),
            )
                .into_response();
        };

        match state.db.friend_status(&from_id, &to_id) {
            Ok(Some(status)) => {
                return axum::Json(json!({"success": true, "status": status})).into_response();
            }
            Ok(None) => {}
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": err.to_string()})),
                )
                    .into_response();
            }
        }
        match state
            .db
            .insert_friend(&from_id, &to_id, "pending", now_secs())
        {
            Ok(()) => {
                tracing::info!(from_id, to_id, "žádost o přátelství vytvořena");
                axum::Json(json!({"success": true, "status": "pending"})).into_response()
            }
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    })
    .await
}
