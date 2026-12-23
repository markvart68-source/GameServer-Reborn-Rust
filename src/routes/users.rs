//! Modul 14 · Uživatelé a statistiky.
//!
//! Náhrada za `mhRoutes/users/users.controller.js` (mount `/mh/users`)
//! a `mhRoutes/userstats/userstats.controller.js` (mount `/mh/userstats`).

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};

use super::common::{blocking, protobuf_response, request_token, xml_error, xml_response};
use crate::app::AppState;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new().route("/", put(put_user).get(get_user))
}

pub fn userstats_router() -> Router<AppState> {
    Router::new().route("/", post(ignore))
}

async fn ignore() -> Response {
    // Originál požadavek ignoruje a vrací prázdné 200.
    (StatusCode::OK, "").into_response()
}

/// PUT /mh/users?applicationUserId=... – UsersResponseMessage hráče.
async fn put_user(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let Some(application_user_id) = query
            .get("applicationUserId")
            .filter(|value| !value.is_empty())
        else {
            return xml_error(
                StatusCode::BAD_REQUEST,
                400,
                "MISSING_VALUE",
                "applicationUserId",
            );
        };
        let Some(token) = request_token(&headers) else {
            return xml_error(
                StatusCode::BAD_REQUEST,
                400,
                "MISSING_VALUE",
                "nucleus_token",
            );
        };
        let user = match state.db.user_by_user_id(application_user_id) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return xml_error(StatusCode::NOT_FOUND, 404, "NOT_FOUND", "applicationUserId");
            }
            Err(err) => {
                tracing::error!(%err, "dotaz na uživatele selhal");
                return super::common::internal_error();
            }
        };
        if user.user_access_token.as_deref() != Some(token.as_str()) {
            return xml_error(
                StatusCode::BAD_REQUEST,
                400,
                "BAD_REQUEST",
                "AccessToken and UserId does not match",
            );
        }
        protobuf_response(&data::UsersResponseMessage {
            user: Some(data::UserIndirectData {
                user_id: user.mayhem_id,
                telemetry_id: Some("42".to_owned()),
            }),
            token: Some(data::TokenData {
                session_key: Some(String::new()),
                expiration_date: Some(0),
            }),
        })
    })
    .await
}

/// GET /mh/users – XML s URI uživatele podle tokenu.
async fn get_user(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let Some(token) = request_token(&headers) else {
            return xml_error(
                StatusCode::BAD_REQUEST,
                400,
                "MISSING_VALUE",
                "nucleus_token",
            );
        };
        match state.db.user_by_access_token(&token) {
            Ok(Some(user)) => {
                let mayhem_id = user.mayhem_id.unwrap_or_default();
                xml_response(format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n        <Resources>\n          <URI>/users/{mayhem_id}</URI>\n        </Resources>"
                ))
            }
            Ok(None) => {
                (StatusCode::NOT_FOUND, "Could not find a user with that token").into_response()
            }
            Err(err) => {
                tracing::error!(%err, "dotaz na uživatele podle tokenu selhal");
                super::common::internal_error()
            }
        }
    })
    .await
}
