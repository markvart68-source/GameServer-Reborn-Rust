//! Modul 9 · Pozvánky (žádosti o přátelství).
//!
//! Náhrada za `src/routes/mhRoutes/games/invitations.controller.js`
//! včetně legacy endpointů a `/2/users` aliasů. Mountuje se stejně
//! jako friends: `/mh/games`, `/friends` i `/2/users`.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde_json::{Value, json};

use super::common::{blocking, iso8601_utc, now_secs, request_token};
use super::friends::empty_page;
use crate::app::AppState;
use crate::db::FriendEntry;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{user_id}/invitations/inbound", get(inbound))
        .route("/{user_id}/invitations/outbound", get(outbound))
        .route(
            "/{user_id}/invitations/outbound/{to_user_id}",
            post(send_invitation),
        )
        .route(
            "/{user_id}/invitations/inbound/{from_user_id}",
            post(accept_invitation),
        )
        .route("/invitations/inbound", post(legacy_inbound))
        .route("/invitations/outbound", post(legacy_outbound))
        .route("/friend/invite", post(legacy_invite))
        .route("/friend/accept", post(legacy_accept))
        .route("/friend/decline", post(legacy_decline))
        .route("/friend/remove", post(legacy_remove))
        .route("/{user_id}/friends/{friend_id}", delete(remove_friend))
        .route("/2/users/{user_id}/invitations/inbound", get(inbound))
        .route("/2/users/{user_id}/invitations/outbound", get(outbound))
        .route(
            "/2/users/{user_id}/invitations/outbound/{to_user_id}",
            post(send_invitation_alias),
        )
        .route(
            "/2/users/{user_id}/invitations/inbound/{from_user_id}",
            post(accept_invitation),
        )
        .route(
            "/2/users/{user_id}/friends/{friend_id}",
            delete(remove_friend_alias),
        )
}

fn format_invitation_entry(entry: &FriendEntry) -> Value {
    json!({
        "timestamp": entry.created_at * 1_000_000,
        "userId": entry.mayhem_id,
        "dateTime": iso8601_utc(entry.created_at),
        "inviteTags": {"invite_surface": "unknown"},
        "userType": "NUCLEUS_USER",
        "displayName": entry.user_name,
        "personaId": entry.mayhem_id,
        "nickName": entry.user_name,
    })
}

fn page(entries: &[FriendEntry]) -> Value {
    let formatted: Vec<Value> = entries.iter().map(format_invitation_entry).collect();
    json!({
        "entries": formatted,
        "pagingInfo": {"size": formatted.len(), "offset": 0, "totalSize": formatted.len()},
    })
}

fn resolve_mayhem_id(state: &AppState, id: &str) -> Option<String> {
    state
        .db
        .user_by_mayhem_or_user_id(id)
        .ok()
        .flatten()
        .and_then(|user| user.mayhem_id)
}

async fn inbound(State(state): State<AppState>, AxumPath(user_id): AxumPath<String>) -> Response {
    blocking(move || {
        let Some(mayhem_id) = resolve_mayhem_id(&state, &user_id) else {
            return axum::Json(empty_page()).into_response();
        };
        match state.db.inbound_invitations(&mayhem_id) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(_) => axum::Json(empty_page()).into_response(),
        }
    })
    .await
}

async fn outbound(State(state): State<AppState>, AxumPath(user_id): AxumPath<String>) -> Response {
    blocking(move || {
        let Some(mayhem_id) = resolve_mayhem_id(&state, &user_id) else {
            return axum::Json(empty_page()).into_response();
        };
        match state.db.outbound_invitations(&mayhem_id) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(_) => axum::Json(empty_page()).into_response(),
        }
    })
    .await
}

/// POST odchozí pozvánka – vždy 204 (i při chybě), jako originál.
async fn send_invitation(
    State(state): State<AppState>,
    AxumPath((user_id, to_user_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        if let (Some(from), Some(to)) = (
            resolve_mayhem_id(&state, &user_id),
            resolve_mayhem_id(&state, &to_user_id),
        ) && state
            .db
            .friend_status_either_way(&from, &to)
            .ok()
            .flatten()
            .is_none()
        {
            let _ = state.db.insert_friend(&from, &to, "pending", now_secs());
        }
        StatusCode::NO_CONTENT.into_response()
    })
    .await
}

/// Alias varianta používá INSERT OR IGNORE bez kontroly duplicity.
async fn send_invitation_alias(
    State(state): State<AppState>,
    AxumPath((user_id, to_user_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        if let (Some(from), Some(to)) = (
            resolve_mayhem_id(&state, &user_id),
            resolve_mayhem_id(&state, &to_user_id),
        ) {
            let _ = state
                .db
                .insert_friend_ignore(&from, &to, "pending", now_secs());
        }
        StatusCode::NO_CONTENT.into_response()
    })
    .await
}

/// POST přijetí pozvánky – vždy 204, vytvoří i reciproční vztah.
async fn accept_invitation(
    State(state): State<AppState>,
    AxumPath((user_id, from_user_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        if let (Some(user), Some(from)) = (
            resolve_mayhem_id(&state, &user_id),
            resolve_mayhem_id(&state, &from_user_id),
        ) && state.db.accept_invitation(&from, &user).unwrap_or(0) > 0
        {
            let _ = state
                .db
                .insert_friend_ignore(&user, &from, "accepted", now_secs());
        }
        StatusCode::NO_CONTENT.into_response()
    })
    .await
}

fn legacy_owner(state: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    let Some(token) = request_token(headers) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "No auth token"})),
        )
            .into_response());
    };
    match state.db.user_by_access_token(&token) {
        Ok(Some(owner)) => owner.mayhem_id.ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response()
        }),
        _ => Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "Invalid token"})),
        )
            .into_response()),
    }
}

async fn legacy_inbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match legacy_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        match state.db.inbound_invitations(&owner) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    })
    .await
}

async fn legacy_outbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match legacy_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        match state.db.outbound_invitations(&owner) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    })
    .await
}

fn body_field(body: &Bytes, key: &str) -> Option<String> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    match parsed.get(key)? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => number.as_i64().map(|n| n.to_string()),
        _ => None,
    }
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({"error": message}))).into_response()
}

async fn legacy_invite(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(to_id)) = (body_field(&body, "fromId"), body_field(&body, "toId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or toId");
        };
        match state.db.friend_status(&from_id, &to_id) {
            Ok(Some(status)) => {
                return (
                    StatusCode::CONFLICT,
                    axum::Json(json!({"error": "Friend request already exists", "status": status})),
                )
                    .into_response();
            }
            Ok(None) => {}
            Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
        match state
            .db
            .insert_friend(&from_id, &to_id, "pending", now_secs())
        {
            Ok(()) => axum::Json(json!({"success": true, "status": "pending"})).into_response(),
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn legacy_accept(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(acceptor_id)) =
            (body_field(&body, "fromId"), body_field(&body, "acceptorId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or acceptorId");
        };
        match state.db.accept_invitation(&from_id, &acceptor_id) {
            Ok(0) => json_error(StatusCode::NOT_FOUND, "Friend request not found"),
            Ok(_) => axum::Json(json!({"success": true, "status": "accepted"})).into_response(),
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn legacy_decline(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(decliner_id)) =
            (body_field(&body, "fromId"), body_field(&body, "declinerId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or declinerId");
        };
        match state.db.delete_friend(&from_id, &decliner_id, "pending") {
            Ok(0) => json_error(StatusCode::NOT_FOUND, "Friend request not found"),
            Ok(_) => axum::Json(json!({"success": true})).into_response(),
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn legacy_remove(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(to_id)) = (body_field(&body, "fromId"), body_field(&body, "toId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or toId");
        };
        match state.db.delete_friend(&from_id, &to_id, "accepted") {
            Ok(0) => json_error(StatusCode::NOT_FOUND, "Friend relationship not found"),
            Ok(_) => axum::Json(json!({"success": true})).into_response(),
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

/// DELETE /{userId}/friends/{friendId} – obousměrné smazání.
/// Originál má v SQL precedenční bug (`A OR B AND status`); tady se
/// maže obousměrně bez ohledu na status jako v alias variantě.
async fn remove_friend(
    State(state): State<AppState>,
    AxumPath((user_id, friend_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        let Some(user) = resolve_mayhem_id(&state, &user_id) else {
            return json_error(StatusCode::NOT_FOUND, "User not found");
        };
        match state.db.delete_friend_both_ways(&user, &friend_id) {
            Ok(0) => json_error(StatusCode::NOT_FOUND, "Friend relationship not found"),
            Ok(_) => StatusCode::NO_CONTENT.into_response(),
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn remove_friend_alias(
    State(state): State<AppState>,
    AxumPath((user_id, friend_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        let Some(user) = resolve_mayhem_id(&state, &user_id) else {
            return json_error(StatusCode::NOT_FOUND, "User not found");
        };
        let Some(friend) = resolve_mayhem_id(&state, &friend_id) else {
            return json_error(StatusCode::NOT_FOUND, "Friend not found");
        };
        match state.db.delete_friend_both_ways(&user, &friend) {
            Ok(_) => StatusCode::NO_CONTENT.into_response(),
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        }
    })
    .await
}
