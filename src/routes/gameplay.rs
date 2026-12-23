//! Modul 13 · Gameplay config (+ ClientConfig z game.index.js).
//!
//! Náhrada za `mhRoutes/gameplayconfig/gameplayconfig.controller.js`
//! a routu `protoClientConfig` z `games/game.index.js`. JSON soubory
//! se čtou z `configs_directory` (originál: `configs/` vůči cwd).

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;

use super::common::{PROTOBUF, blocking, internal_error};
use crate::app::AppState;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new().route("/", get(gameplay_config))
}

#[derive(Deserialize)]
struct GameplayConfigJson {
    #[serde(default)]
    item: Vec<NameValueJson>,
}

#[derive(Deserialize)]
struct NameValueJson {
    name: Option<String>,
    value: Option<String>,
}

#[derive(Deserialize)]
struct ClientConfigJson {
    #[serde(default)]
    items: Vec<ClientConfigItemJson>,
}

#[derive(Deserialize)]
struct ClientConfigItemJson {
    #[serde(rename = "clientConfigId")]
    client_config_id: Option<i32>,
    name: Option<String>,
    value: Option<String>,
}

fn protobuf_cached<M: prost::Message>(message: &M) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, PROTOBUF),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        message.encode_to_vec(),
    )
        .into_response()
}

/// GET /mh/gameplayconfig – GameplayConfigResponse z JSON souboru.
async fn gameplay_config(State(state): State<AppState>) -> Response {
    blocking(move || {
        let path = state.config.configs_directory.join("GameplayConfig.json");
        let parsed: GameplayConfigJson = match std::fs::read_to_string(&path)
            .map_err(|err| err.to_string())
            .and_then(|text| serde_json::from_str(&text).map_err(|err| err.to_string()))
        {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::error!(%err, path = %path.display(), "GameplayConfig nelze načíst");
                return internal_error();
            }
        };
        let message = data::GameplayConfigResponse {
            item: parsed
                .item
                .into_iter()
                .map(|item| data::NameValue {
                    name: item.name,
                    value: item.value,
                })
                .collect(),
            error: None,
        };
        protobuf_cached(&message)
    })
    .await
}

/// GET /mh/games/bg_gameserver_plugin/protoClientConfig/ –
/// ClientConfigResponse z JSON souboru.
pub async fn client_config(State(state): State<AppState>) -> Response {
    blocking(move || {
        let path = state.config.configs_directory.join("ClientConfig.json");
        let parsed: ClientConfigJson = match std::fs::read_to_string(&path)
            .map_err(|err| err.to_string())
            .and_then(|text| serde_json::from_str(&text).map_err(|err| err.to_string()))
        {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::error!(%err, path = %path.display(), "ClientConfig nelze načíst");
                return internal_error();
            }
        };
        let message = data::ClientConfigResponse {
            items: parsed
                .items
                .into_iter()
                .map(|item| data::client_config_response::ClientConfigItem {
                    client_config_id: item.client_config_id,
                    name: item.name,
                    value: item.value,
                })
                .collect(),
        };
        protobuf_cached(&message)
    })
    .await
}
