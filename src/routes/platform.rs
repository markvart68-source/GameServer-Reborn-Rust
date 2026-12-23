//! Modul 15 · Director a user platform.
//!
//! Náhrada za `directorRoutes/platform/platform.controller.js`
//! (mount `/director/api`) a `userRoutes/platform/platform.controller.js`
//! (mount `/user/api`).

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};

use super::common::{blocking, internal_error};
use crate::app::AppState;

pub fn director_router() -> Router<AppState> {
    Router::new()
        .route(
            "/{platform}/getDirectionByPackage",
            get(direction_by_package),
        )
        .route("/{platform}/getDirectionByBundle", get(direction_by_bundle))
}

pub fn user_router() -> Router<AppState> {
    Router::new()
        .route("/{platform}/getDeviceID", get(get_device_id))
        .route("/{platform}/validateDeviceID", get(validate_device_id))
        .route("/{platform}/getAnonUid", get(get_anon_uid))
}

async fn direction_by_package(
    State(state): State<AppState>,
    AxumPath(platform): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if query.get("packageId").is_none_or(|value| value.is_empty()) {
        return (StatusCode::BAD_REQUEST, "Error 400: No packageId").into_response();
    }
    direction(state, platform).await
}

async fn direction_by_bundle(
    State(state): State<AppState>,
    AxumPath(platform): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if query.get("bundleId").is_none_or(|value| value.is_empty()) {
        return (StatusCode::BAD_REQUEST, "Error 400: No bundleId").into_response();
    }
    direction(state, platform).await
}

/// Obsah directions JSON s přepsaným clientId/mdmAppKey a všemi
/// serverData URL na tento server (jako originál; packageId/bundleId
/// se jinak ignoruje, soubor je vždy simpsons4_row).
async fn direction(state: AppState, platform: String) -> Response {
    blocking(move || {
        let path = state
            .config
            .directions_directory
            .join("com.ea.game.simpsons4_row.json");
        let mut content: Value = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(err) => {
                    tracing::error!(%err, path = %path.display(), "directions JSON je neplatný");
                    return internal_error();
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return axum::Json(json!({"message": "Could not find that packageId"}))
                    .into_response();
            }
            Err(err) => {
                tracing::error!(%err, path = %path.display(), "directions nelze přečíst");
                return internal_error();
            }
        };
        if let Some(object) = content.as_object_mut() {
            object.insert(
                "clientId".to_owned(),
                Value::String(format!("simpsons4-{platform}-client")),
            );
            object.insert(
                "mdmAppKey".to_owned(),
                Value::String(format!("simpsons-4-{platform}")),
            );
            let server_url = format!("http://{}:{}", state.config.ip, state.config.listen_port);
            if let Some(server_data) = object.get_mut("serverData").and_then(Value::as_array_mut) {
                for item in server_data {
                    if let Some(item) = item.as_object_mut() {
                        item.insert("value".to_owned(), Value::String(server_url.clone()));
                    }
                }
            }
        }
        axum::Json(content).into_response()
    })
    .await
}

async fn get_device_id() -> Response {
    // Originál: sha256 aktuálního data v hexu; hodnota není důležitá,
    // stačí náhodných 64 hex znaků.
    let device_id = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    axum::Json(json!({
        "deviceId": device_id,
        "resultCode": 0,
        "serverApiVersion": "1.0.0",
    }))
    .into_response()
}

async fn validate_device_id(Query(query): Query<HashMap<String, String>>) -> Response {
    axum::Json(json!({
        "deviceId": query.get("eadeviceid"),
        "resultCode": 0,
        "serverApiVersion": "1.0.0",
    }))
    .into_response()
}

async fn get_anon_uid(State(state): State<AppState>) -> Response {
    // Originál vrací natvrdo 1000000000000; tady starting_uid z configu
    // (výchozí hodnota je stejná).
    axum::Json(json!({
        "resultCode": 0,
        "serverApiVersion": "1.0.0",
        "uid": state.config.starting_uid,
    }))
    .into_response()
}
