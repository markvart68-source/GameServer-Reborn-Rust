//! Modul 11 · Eventy (akce přátel uložené v `.events` souboru).
//!
//! Náhrada za `src/routes/mhRoutes/games/event.controller.js`.
//! Druhá GET registrace originálu (`?events=1`) je nedosažitelná,
//! protože první handler vždy odpoví – v Rustu proto není.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use prost::Message;

use super::common::{
    LAND_UPDATE_RESPONSE, blocking, missing_token, protobuf_response, request_token, xml_response,
};
use crate::app::AppState;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/bg_gameserver_plugin/event/{friend_id}/protoland/",
            get(get_events).post(post_event),
        )
        .route(
            "/bg_gameserver_plugin/event/{friend_id}/protoland",
            get(get_events).post(post_event),
        )
}

pub fn events_path(data_directory: &Path, mayhem_id: &str) -> PathBuf {
    data_directory
        .join(mayhem_id)
        .join(format!("{mayhem_id}.events"))
}

/// Smaže `.events` soubor po uložení města (clearEventsFile originálu).
pub fn clear_events_file(data_directory: &Path, mayhem_id: &str) {
    let path = events_path(data_directory, mayhem_id);
    match std::fs::remove_file(&path) {
        Ok(()) => tracing::info!(mayhem_id, "events soubor po uložení města smazán"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => tracing::error!(%err, path = %path.display(), "mazání events souboru selhalo"),
    }
}

fn empty_events() -> Response {
    protobuf_response(&data::EventsMessage { event: Vec::new() })
}

/// GET event protoland – čekající eventy vlastníka. Bez autentizace
/// (jako originál); poškozený/chybějící soubor → prázdné eventy.
async fn get_events(
    State(state): State<AppState>,
    AxumPath(friend_id): AxumPath<String>,
) -> Response {
    blocking(move || {
        let path = events_path(&state.config.data_directory, &friend_id);
        match std::fs::read(&path) {
            Ok(bytes) => match data::EventsMessage::decode(bytes.as_slice()) {
                Ok(decoded) => {
                    tracing::info!(friend_id, count = decoded.event.len(), "eventy načteny");
                    super::common::protobuf_bytes(bytes)
                }
                Err(err) => {
                    tracing::warn!(%err, friend_id, "events soubor je poškozený");
                    empty_events()
                }
            },
            Err(_) => empty_events(),
        }
    })
    .await
}

/// POST event protoland – uloží akci přítele do `.events` vlastníka.
/// Token hlavička musí existovat, ale originál ji neověřuje proti DB.
async fn post_event(
    State(state): State<AppState>,
    AxumPath(to_player_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        if request_token(&headers).is_none() {
            return missing_token();
        }
        let mut event = match data::EventMessage::decode(body.as_ref()) {
            Ok(event) => event,
            Err(err) => {
                // Originál při nedekódovatelném těle tiše vrací úspěch.
                tracing::warn!(%err, "EventMessage nelze dekódovat");
                return xml_response(LAND_UPDATE_RESPONSE);
            }
        };

        // Cíl i odesílatel z těla mají přednost před URL (jako originál).
        let owner_id = event
            .to_player_id
            .clone()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| to_player_id.clone());
        let visitor_id = event
            .from_player_id
            .clone()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| to_player_id.clone());
        let visitor_name = event
            .event_data
            .as_ref()
            .and_then(|d| d.display_name.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Visitor".to_owned());

        event.id = Some(uuid::Uuid::new_v4().to_string());
        event.from_player_id = Some(visitor_id);
        event.to_player_id = Some(owner_id.clone());
        let event_data = event.event_data.get_or_insert_with(Default::default);
        event_data.display_name_len = Some(visitor_name.chars().count() as i32);
        event_data.display_name = Some(visitor_name);

        let player_dir = state.config.data_directory.join(&owner_id);
        if let Err(err) = std::fs::create_dir_all(&player_dir) {
            tracing::error!(%err, dir = %player_dir.display(), "nelze vytvořit adresář hráče");
            return super::common::internal_error();
        }
        let path = events_path(&state.config.data_directory, &owner_id);
        let mut events = std::fs::read(&path)
            .ok()
            .and_then(|bytes| data::EventsMessage::decode(bytes.as_slice()).ok())
            .unwrap_or_default();
        // Údaje pro tracking akce přítele (modul 20) před přesunem.
        let building_instance = i64::from(
            event
                .event_data
                .as_ref()
                .and_then(|d| d.building_instance_id)
                .unwrap_or(0),
        );
        let action_type = event
            .event_type
            .clone()
            .unwrap_or_else(|| "event".to_owned());
        let action_visitor = event.from_player_id.clone().unwrap_or_default();
        let action_visitor_name = event
            .event_data
            .as_ref()
            .and_then(|d| d.display_name.clone())
            .unwrap_or_else(|| "Visitor".to_owned());
        events.event.push(event);
        if let Err(err) = std::fs::write(&path, events.encode_to_vec()) {
            tracing::error!(%err, path = %path.display(), "zápis events souboru selhal");
            return super::common::internal_error();
        }
        crate::friend_visits::record_friend_action(
            &state.db,
            &action_visitor,
            &action_visitor_name,
            &owner_id,
            building_instance,
            &action_type,
            true,
        );
        tracing::info!(owner = owner_id, count = events.event.len(), "event uložen");
        xml_response(LAND_UPDATE_RESPONSE)
    })
    .await
}
