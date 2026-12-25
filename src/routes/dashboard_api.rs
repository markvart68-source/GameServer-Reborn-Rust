//! Modul 23 · Dashboard API.
//!
//! Náhrada za `src/routes/dashboardRoutes/api/api.controller.js`
//! (1470 řádků). Stejný router se mountuje pod `/dashboard/api`
//! i `/userdash/api` jako v originálu: admin endpointy vyžadují
//! přihlášení do dashboardu (viz [`super::dashboard`]) – čtení
//! a bezpečné akce smí i moderátor, konfigurace, restore/mazání,
//! hromadné akce, start/stop/restart a aktualizace jen plný
//! admin (moderátor dostane 403, `x-admin-key` je plný admin),
//! friends endpointy
//! cookie `userToken` hráče. Tvar JSON odpovědí kopíruje originál.
//!
//! Import města (admin `savefiles/upload` i userdash
//! `uploadTown`) soubor před uložením ověří jako platný
//! `LandMessage`, původní město zálohuje vedle něj jako
//! `<soubor>.bak-<čas>` a zapisuje atomicky; neplatný soubor
//! se odmítne a původní město zůstane beze změny.
//!
//! Odchylky z bezpečnostních důvodů: `friends/debug/all-users`
//! vyžaduje admina (originál stačil jakýkoli token v cookie, ani
//! neověřoval existenci uživatele) a mazání souborů validuje
//! MayhemId proti path traversal. Zálohy (Fáze 5) běží přes
//! [`crate::backup::BackupManager`]; obnova drží maintenance
//! write zámek a po výměně dat znovu otevírá databázi.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Multipart, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use super::common::{blocking, now_ms, now_secs};
use super::dashboard::{
    admin_actor, admin_unauthorized, audit, cookie_value, is_admin, require_full_admin,
};
use crate::app::AppState;
use crate::config::Config;
use crate::db::UserRecord;
use crate::event_schedule::{
    event_name_for, normalize_lobby_time_ms, normalize_window_secs, schedule_state,
    validate_schedule,
};

/// POST /dashboard/api/tsto/handshake – ověří TSTO API klíč
/// přes GET https://tsto.app/api/handshake (jen admin, na
/// vyžádání; výsledek se 5 minut cachuje).
async fn tsto_handshake(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    if !state.config.use_tsto_api {
        return axum::Json(json!({"enabled": false, "valid": false,
            "message": "TSTO API není zapnuté (use_tsto_api = false)."}))
        .into_response();
    }
    if state.config.tsto_api_key.trim().is_empty() {
        return axum::Json(json!({"enabled": true, "valid": false,
            "message": "Chybí tsto_api_key v config.toml."}))
        .into_response();
    }
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<Option<(Instant, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((at, valid)) = *guard
        && at.elapsed() < std::time::Duration::from_secs(300)
    {
        return axum::Json(json!({"enabled": true, "valid": valid, "cached": true,
            "message": if valid { "TSTO API klíč je platný." } else { "TSTO API klíč není platný." }})).into_response();
    }
    match crate::tsto::handshake(&state.config.tsto_api_key).await {
        Ok(valid) => {
            if let Ok(mut guard) = cache.lock() {
                *guard = Some((Instant::now(), valid));
            }
            audit(
                &state,
                &admin_actor(&state, &headers),
                "tsto_handshake",
                if valid { "valid" } else { "invalid" },
            );
            axum::Json(json!({"enabled": true, "valid": valid, "cached": false,
                "message": if valid { "TSTO API klíč je platný." } else { "TSTO API klíč není platný." }})).into_response()
        }
        Err(err) => axum::Json(json!({"enabled": true, "valid": false,
            "message": format!("Ověření klíče selhalo: {err}")}))
        .into_response(),
    }
}

fn json_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
}

fn str_field(body: &Value, name: &str) -> Option<String> {
    body.get(name)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn i64_field(body: &Value, name: &str) -> Option<i64> {
    body.get(name).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
}

/// MayhemId smí být jen bezpečný název adresáře (ochrana proti
/// path traversal při mazání/uploadu save souborů).
fn safe_mayhem_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn user_dir(state: &AppState, mayhem_id: &str) -> PathBuf {
    state.config.data_directory.join(mayhem_id)
}

fn statistics_json(state: &AppState) -> Value {
    let stats = state.sessions.statistics();
    json!({
        "totalActive": stats.total_active,
        "averageSessionLength": stats.average_session_length_secs,
        "longestSession": stats.longest_session_secs,
        "shortestSession": stats.shortest_session_secs,
        "serverDistribution": stats.server_distribution,
    })
}

// --- Players ---

async fn players_current(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"success": false, "error": "Invalid or Empty Key"})),
        )
            .into_response();
    }
    let now = Instant::now();
    let now_epoch_ms = now_ms();
    let players: Vec<Value> = state
        .sessions
        .active_sessions()
        .iter()
        .map(|s| {
            json!({
                "sessionId": s.session_id,
                "userId": s.user_id,
                "mayhemId": s.mayhem_id,
                "hostname": s.hostname,
                "username": s.username,
                "visitingFriendId": s.visiting_friend_id,
                "connectedAt": now_epoch_ms - (s.seconds_active(now) as i64 * 1000),
                "lastActive": now_epoch_ms - (s.last_activity_seconds_ago(now) as i64 * 1000),
                "secondsActive": s.seconds_active(now),
                "lastActivitySeconds": s.last_activity_seconds_ago(now),
            })
        })
        .collect();
    axum::Json(json!({
        "success": true,
        "data": {
            "players": players,
            "statistics": statistics_json(&state),
            "timestamp": now_ms(),
        }
    }))
    .into_response()
}

/// Veřejný jako v originálu – vrací jen počet aktivních hráčů.
async fn players_count(State(state): State<AppState>) -> Response {
    axum::Json(json!({
        "success": true,
        "data": state.sessions.active_player_count(),
        "timestamp": now_ms(),
    }))
    .into_response()
}

async fn players_statistics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"success": false, "error": "Invalid or Empty Key"})),
        )
            .into_response();
    }
    axum::Json(json!({
        "success": true,
        "data": statistics_json(&state),
        "timestamp": now_ms(),
    }))
    .into_response()
}

// --- General ---

async fn general_statistics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    axum::Json(json!({
        "status": if state.running.load(Ordering::Relaxed) { "Online" } else { "Offline" },
        "uptime": state.started_at.elapsed().as_secs_f64(),
        "connectedUsers": state.sessions.active_player_count(),
    }))
    .into_response()
}

async fn general_start(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    state.running.store(true, Ordering::Relaxed);
    audit(&state, &actor, "server_start", "");
    tracing::info!("server zapnut z admin dashboardu");
    (StatusCode::OK, "Started Server").into_response()
}

async fn general_stop(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    state.running.store(false, Ordering::Relaxed);
    audit(&state, &actor, "server_stop", "");
    tracing::info!("server vypnut z admin dashboardu (dashboard zůstává dostupný)");
    (StatusCode::OK, "Stopped Server").into_response()
}

// --- Event ---

/// Ruční nastavení eventu z dashboardu. Ukládá se jako ruční
/// čas; aktivní naplánovaný event má přednost a ruční čas se
/// použije po jeho skončení (odpověď to hlásí přes
/// `activeScheduleId` / `overridden`).
async fn event_set(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let ts = normalize_lobby_time_ms(i64_field(&body, "timestamp").unwrap_or(0));
    state.manual_lobby_time.store(ts, Ordering::Relaxed);
    crate::event_schedule::reconcile(&state, now_secs());
    tracing::info!(lobby_time = ts, "ruční lobbyTime nastaven z dashboardu");
    audit(&state, &actor, "event_set", &format!("lobbyTime={ts}"));
    event_status_json(&state)
}

fn event_status_json(state: &AppState) -> Response {
    let lobby_time = state.lobby_time.load(Ordering::Relaxed);
    let manual = state.manual_lobby_time.load(Ordering::Relaxed);
    let active_schedule_id = state.active_schedule_id.load(Ordering::Relaxed);
    axum::Json(json!({
        "lobbyTime": lobby_time,
        "eventName": event_name_for(lobby_time),
        "manualLobbyTime": manual,
        "manualEventName": event_name_for(manual),
        "activeScheduleId": if active_schedule_id == 0 { Value::Null } else { json!(active_schedule_id) },
        "overridden": active_schedule_id != 0,
    }))
    .into_response()
}

async fn event_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    crate::event_schedule::reconcile_throttled(&state);
    event_status_json(&state)
}

fn schedule_json(schedule: &crate::db::EventSchedule, now: i64) -> Value {
    json!({
        "id": schedule.id,
        "name": schedule.name,
        "lobbyTime": schedule.lobby_time_ms,
        "eventName": event_name_for(schedule.lobby_time_ms),
        "startsAt": schedule.starts_at,
        "endsAt": schedule.ends_at,
        "enabled": schedule.enabled,
        "state": schedule_state(schedule, now),
        "createdBy": schedule.created_by,
        "createdAt": schedule.created_at,
    })
}

/// GET /dashboard/api/event/schedules – naplánované eventy
/// od–do plus aktuální stav (efektivní/ruční čas, aktivní plán).
async fn event_schedules_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        crate::event_schedule::reconcile(&state, now_secs());
        let now = now_secs();
        match state.db.list_event_schedules() {
            Ok(schedules) => {
                let lobby_time = state.lobby_time.load(Ordering::Relaxed);
                let manual = state.manual_lobby_time.load(Ordering::Relaxed);
                let active_schedule_id = state.active_schedule_id.load(Ordering::Relaxed);
                axum::Json(json!({
                    "schedules": schedules.iter().map(|s| schedule_json(s, now)).collect::<Vec<_>>(),
                    "lobbyTime": lobby_time,
                    "eventName": event_name_for(lobby_time),
                    "manualLobbyTime": manual,
                    "activeScheduleId": if active_schedule_id == 0 { Value::Null } else { json!(active_schedule_id) },
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, "čtení naplánovaných eventů selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/event/schedules – naplánuje event
/// `{name?, timestamp, startsAt, endsAt}` (časy okna unix
/// sekundy, případně milisekundy). Plán se v okně zapne
/// automaticky a po skončení se obnoví ruční čas.
async fn event_schedules_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let name = str_field(&body, "name").unwrap_or_default();
    let lobby_time_ms = normalize_lobby_time_ms(
        i64_field(&body, "timestamp")
            .or_else(|| i64_field(&body, "lobbyTime"))
            .unwrap_or(0),
    );
    let starts_at = normalize_window_secs(i64_field(&body, "startsAt").unwrap_or(0));
    let ends_at = normalize_window_secs(i64_field(&body, "endsAt").unwrap_or(0));
    let now = now_secs();
    let name = match validate_schedule(&name, lobby_time_ms, starts_at, ends_at, now) {
        Ok(name) => name,
        Err(message) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({ "error": message })),
            )
                .into_response();
        }
    };
    blocking(move || {
        match state.db.insert_event_schedule(
            &name,
            lobby_time_ms,
            starts_at,
            ends_at,
            &actor.actor,
            now,
        ) {
            Ok(id) => {
                audit(
                    &state,
                    &actor,
                    "event_schedule_create",
                    &format!(
                        "id={id} name={name:?} lobbyTime={lobby_time_ms} starts_at={starts_at} ends_at={ends_at}"
                    ),
                );
                crate::event_schedule::reconcile(&state, now_secs());
                let schedules = state.db.list_event_schedules().unwrap_or_default();
                let created = schedules.iter().find(|s| s.id == id);
                axum::Json(json!({
                    "schedule": created.map(|s| schedule_json(s, now_secs())),
                    "activeScheduleId": state.active_schedule_id.load(Ordering::Relaxed),
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, "vytvoření naplánovaného eventu selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/event/schedules/delete `{id}` – smaže
/// plán; byl-li aktivní, hned se obnoví ruční čas.
async fn event_schedules_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let id = i64_field(&json_body(&body), "id").unwrap_or(0);
    blocking(move || match state.db.delete_event_schedule(id) {
        Ok(0) => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": "Plán neexistuje." })),
        )
            .into_response(),
        Ok(_) => {
            audit(&state, &actor, "event_schedule_delete", &format!("id={id}"));
            crate::event_schedule::reconcile(&state, now_secs());
            event_status_json(&state)
        }
        Err(err) => {
            tracing::error!(%err, "mazání naplánovaného eventu selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    })
    .await
}

/// POST /dashboard/api/event/schedules/toggle `{id, enabled}` –
/// zapne/vypne plán bez mazání (vypnutí aktivního obnoví
/// ruční čas, zapnutí v okně event hned aktivuje).
async fn event_schedules_toggle(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let id = i64_field(&body, "id").unwrap_or(0);
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({ "error": "Chybí enabled (true/false)." })),
        )
            .into_response();
    };
    blocking(
        move || match state.db.set_event_schedule_enabled(id, enabled, now_secs()) {
            Ok(0) => (
                StatusCode::NOT_FOUND,
                axum::Json(json!({ "error": "Plán neexistuje." })),
            )
                .into_response(),
            Ok(_) => {
                audit(
                    &state,
                    &actor,
                    "event_schedule_toggle",
                    &format!("id={id} enabled={enabled}"),
                );
                crate::event_schedule::reconcile(&state, now_secs());
                event_status_json(&state)
            }
            Err(err) => {
                tracing::error!(%err, "přepnutí naplánovaného eventu selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        },
    )
    .await
}

// --- Statistiky ---

#[derive(Deserialize)]
struct StatsQuery {
    days: Option<i64>,
}

/// GET /dashboard/api/stats?days=14|30 – denní aktivní hráči
/// (unikátní úspěšná přihlášení z PlayerLogins) a nové účty
/// (UserData.CreatedAt), dny v UTC. Jen pro admina.
async fn stats_daily(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StatsQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let days = query.days.unwrap_or(14);
    if days != 14 && days != 30 {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({ "error": "days musí být 14 nebo 30." })),
        )
            .into_response();
    }
    blocking(move || match state.db.daily_stats(days, now_secs()) {
        Ok(stats) => axum::Json(json!({
            "days": days,
            "series": stats.series.iter().map(|day| json!({
                "date": crate::stats::day_label(day.day_start),
                "dayStart": day.day_start,
                "activePlayers": day.active_players,
                "newAccounts": day.new_accounts,
            })).collect::<Vec<_>>(),
            "distinctActivePlayers": stats.distinct_active_players,
            "totalUsers": stats.total_users,
            "unknownCreatedAccounts": stats.unknown_created_accounts,
        }))
        .into_response(),
        Err(err) => {
            tracing::error!(%err, "čtení statistik selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    })
    .await
}

// --- Users ---

fn paging(body: &Value) -> (i64, i64, String) {
    let page = i64_field(body, "page").unwrap_or(1).max(1);
    let page_size = i64_field(body, "pageSize").unwrap_or(10).clamp(1, 200);
    let query = str_field(body, "query").unwrap_or_default();
    (page, page_size, query)
}

async fn users_get(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let (page, page_size, query) = paging(&json_body(&body));
    blocking(move || match state.db.list_users(page, page_size, &query) {
        Ok(rows) => {
            // Ban/whitelist stav (hráči bez záznamu = výchozí).
            let access: std::collections::HashMap<String, crate::db::PlayerAccess> = state
                .db
                .all_player_access()
                .unwrap_or_default()
                .into_iter()
                .map(|a| (a.mayhem_id.clone(), a))
                .collect();
            let data: Vec<Value> = rows
                .iter()
                .map(|u| {
                    let a = u.mayhem_id.as_deref().and_then(|id| access.get(id));
                    json!({
                        "UserName": u.user_name,
                        "UserEmail": u.user_email,
                        "MayhemId": u.mayhem_id,
                        "UserId": u.user_id,
                        "LastPlayedTime": u.last_played_time,
                        "Banned": a.is_some_and(|a| a.banned),
                        "BanReason": a.and_then(|a| a.ban_reason.clone()),
                        "Whitelisted": a.is_some_and(|a| a.whitelisted),
                    })
                })
                .collect();
            axum::Json(json!({
                "data": data,
                "whitelistEnabled": state.config.whitelist_enabled,
            }))
            .into_response()
        }
        Err(err) => {
            tracing::error!(%err, "dashboard users/get selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    })
    .await
}

async fn users_update(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let (Some(mayhem_id), Some(field)) = (str_field(&body, "mayhemId"), str_field(&body, "field"))
    else {
        return (StatusCode::BAD_REQUEST, "Invalid field").into_response();
    };
    if !matches!(
        field.as_str(),
        "UserName" | "UserEmail" | "MayhemId" | "UserId"
    ) {
        return (StatusCode::BAD_REQUEST, "Invalid field").into_response();
    }
    let new_value = body
        .get("newValue")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    blocking(
        move || match state.db.update_user_field(&mayhem_id, &field, &new_value) {
            Ok(_) => {
                // Detail bez nové hodnoty (může být e-mail hráče).
                audit(
                    &state,
                    &actor,
                    "user_update",
                    &format!("mayhemId={mayhem_id} field={field}"),
                );
                StatusCode::OK.into_response()
            }
            Err(err) => {
                let message = err.to_string();
                if message.contains("neplatné pole") {
                    (StatusCode::BAD_REQUEST, "Invalid field").into_response()
                } else {
                    tracing::error!(%err, "dashboard users/update selhal");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            }
        },
    )
    .await
}

async fn users_delete(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    let wipe_email = state
        .db
        .user_by_mayhem_id(&mayhem_id)
        .ok()
        .flatten()
        .and_then(|u| u.user_email)
        .filter(|e| !e.trim().is_empty());
    let wipe_state = state.clone();
    let response = blocking(move || {
        let exists = state
            .db
            .user_by_mayhem_id(&mayhem_id)
            .ok()
            .flatten()
            .is_some();
        if !exists {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        }
        if let Err(err) = state.db.delete_user_by_mayhem_id(&mayhem_id) {
            tracing::error!(%err, "dashboard users/delete selhal");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        let dir = user_dir(&state, &mayhem_id);
        if dir.exists()
            && let Err(err) = std::fs::remove_dir_all(&dir)
        {
            tracing::warn!(%err, ?dir, "smazání dat uživatele selhalo");
        }
        state.town_cache.invalidate(&mayhem_id);
        audit(
            &state,
            &actor,
            "user_delete",
            &format!("mayhemId={mayhem_id}"),
        );
        (StatusCode::OK, "Deleted user").into_response()
    })
    .await;
    if response.status() == StatusCode::OK
        && let Some(email) = wipe_email
    {
        tokio::spawn(async move {
            crate::tsto::wipe_notice(&wipe_state, &email, "admin").await;
        });
    }
    response
}

// --- Ban / whitelist, hromadné akce, přehled přihlášení ---

fn bool_field(body: &Value, name: &str) -> Option<bool> {
    body.get(name).and_then(Value::as_bool)
}

fn access_json(access: &crate::db::PlayerAccess) -> Value {
    json!({
        "mayhemId": access.mayhem_id,
        "banned": access.banned,
        "banReason": access.ban_reason,
        "bannedAt": access.banned_at,
        "bannedBy": access.banned_by,
        "whitelisted": access.whitelisted,
    })
}

/// POST /dashboard/api/users/ban {mayhemId, banned, reason}
/// Ban vyžaduje důvod (max 500 znaků), ukončí aktivní session
/// hráče a connect login mu pak vrací 403 s důvodem.
async fn users_ban(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    let Some(banned) = bool_field(&body, "banned") else {
        return (StatusCode::BAD_REQUEST, "Missing banned").into_response();
    };
    let reason = str_field(&body, "reason").unwrap_or_default();
    if banned && (reason.trim().is_empty() || reason.chars().count() > 500) {
        return (
            StatusCode::BAD_REQUEST,
            "Ban reason is required (max 500 chars)",
        )
            .into_response();
    }
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/ban selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        match state.db.set_player_banned(
            &mayhem_id,
            banned,
            reason.trim(),
            &actor.actor,
            now_secs(),
        ) {
            Ok(access) => {
                let mut session_ended = false;
                if banned && let Some(user_id) = user.user_id {
                    session_ended = state.sessions.end_session(&user_id.to_string());
                }
                if banned {
                    audit(
                        &state,
                        &actor,
                        "user_ban",
                        &format!("mayhemId={mayhem_id} reason={}", reason.trim()),
                    );
                } else {
                    audit(
                        &state,
                        &actor,
                        "user_unban",
                        &format!("mayhemId={mayhem_id}"),
                    );
                }
                let mut out = access_json(&access);
                out["success"] = json!(true);
                out["sessionEnded"] = json!(session_ended);
                axum::Json(out).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/ban selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/users/whitelist {mayhemId, whitelisted}
/// Platí, jen když je v configu `whitelist_enabled = true`;
/// příznak jde nastavit i předem při vypnutém režimu.
async fn users_whitelist(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    let Some(whitelisted) = bool_field(&body, "whitelisted") else {
        return (StatusCode::BAD_REQUEST, "Missing whitelisted").into_response();
    };
    blocking(move || {
        match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/whitelist selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        }
        match state
            .db
            .set_player_whitelisted(&mayhem_id, whitelisted, now_secs())
        {
            Ok(access) => {
                audit(
                    &state,
                    &actor,
                    if whitelisted {
                        "user_whitelist_add"
                    } else {
                        "user_whitelist_remove"
                    },
                    &format!("mayhemId={mayhem_id}"),
                );
                let mut out = access_json(&access);
                out["success"] = json!(true);
                out["whitelistEnabled"] = json!(state.config.whitelist_enabled);
                axum::Json(out).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/whitelist selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// Cíl hromadné akce: všichni hráči, nebo vybraný seznam
/// MayhemId. Validace: `confirm` musí být true (potvrzení
/// v UI i pro API klienty), seznam nesmí být prázdný, max
/// 1000 položek, každá bezpečné MayhemId, duplicity se
/// odstraní. Vrací (scope, mayhem_ids) nebo chybovou odpověď.
fn bulk_targets(state: &AppState, body: &Value) -> Result<(String, Vec<String>), Response> {
    if bool_field(body, "confirm") != Some(true) {
        return Err((StatusCode::BAD_REQUEST, "Bulk action requires confirm=true").into_response());
    }
    match str_field(body, "scope").as_deref() {
        Some("all") => match state.db.all_mayhem_ids() {
            Ok(ids) => Ok(("all".to_owned(), ids)),
            Err(err) => {
                tracing::error!(%err, "hromadná akce: výpis hráčů selhal");
                Err((StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response())
            }
        },
        Some("selected") => {
            let Some(list) = body.get("mayhemIds").and_then(Value::as_array) else {
                return Err((StatusCode::BAD_REQUEST, "Missing mayhemIds").into_response());
            };
            if list.is_empty() || list.len() > 1000 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "mayhemIds must contain 1..1000 ids",
                )
                    .into_response());
            }
            let mut ids: Vec<String> = Vec::new();
            for item in list {
                let Some(id) = item.as_str().filter(|id| safe_mayhem_id(id)) else {
                    return Err(
                        (StatusCode::BAD_REQUEST, "Invalid mayhemId in list").into_response()
                    );
                };
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_owned());
                }
            }
            Ok(("selected".to_owned(), ids))
        }
        _ => Err((StatusCode::BAD_REQUEST, "Invalid scope (all|selected)").into_response()),
    }
}

fn bulk_result(
    action: &str,
    scope: &str,
    targeted: usize,
    affected: usize,
    errors: Vec<Value>,
) -> Response {
    axum::Json(json!({
        "success": true,
        "action": action,
        "scope": scope,
        "targeted": targeted,
        "affected": affected,
        "failed": errors.len(),
        "errors": errors,
    }))
    .into_response()
}

/// POST /dashboard/api/bulk/donuts
/// {action: add|remove|set, amount, scope: all|selected,
///  mayhemIds?: [...], confirm: true}
/// Donuty jdou přes currency_store (donuts.txt je zdroj
/// pravdy, .currency se synchronizuje). Částečné chyby
/// (neexistující hráč, přetečení, IO) se hlásí v `errors`,
/// ostatní hráči se zpracují. Odebrání pod nulu se ořízne
/// na 0. Amount: add/remove 1..=1e9, set 0..=1e9.
async fn bulk_donuts(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(action) =
        str_field(&body, "action").filter(|a| matches!(a.as_str(), "add" | "remove" | "set"))
    else {
        return (StatusCode::BAD_REQUEST, "Invalid action (add|remove|set)").into_response();
    };
    let Some(amount) = i64_field(&body, "amount") else {
        return (StatusCode::BAD_REQUEST, "Missing amount").into_response();
    };
    let amount_ok = if action == "set" {
        (0..=1_000_000_000).contains(&amount)
    } else {
        (1..=1_000_000_000).contains(&amount)
    };
    if !amount_ok {
        return (StatusCode::BAD_REQUEST, "Amount out of range").into_response();
    }
    blocking(move || {
        let (scope, ids) = match bulk_targets(&state, &body) {
            Ok(targets) => targets,
            Err(response) => return response,
        };
        let targeted = ids.len();
        let mut affected = 0usize;
        let mut errors: Vec<Value> = Vec::new();
        for mayhem_id in &ids {
            let result = (|| -> Result<(), String> {
                let user = state
                    .db
                    .user_by_mayhem_id(mayhem_id)
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "player not found".to_owned())?;
                let path = currency_path(&state, &user)
                    .ok_or_else(|| "player has no mayhemId".to_owned())?;
                let mut donuts = crate::currency_store::load(
                    mayhem_id,
                    &path,
                    state.config.starting_donuts,
                )
                .map_err(|err| err.to_string())?;
                let balance = i64::from(donuts.balance);
                let new_balance = match action.as_str() {
                    "add" => balance
                        .checked_add(amount)
                        .filter(|v| *v <= i64::from(i32::MAX))
                        .ok_or_else(|| "balance would overflow".to_owned())?,
                    "remove" => (balance - amount).max(0),
                    _ => amount,
                };
                donuts.balance = new_balance as i32;
                if action == "add" {
                    donuts.total_awarded = i64::from(donuts.total_awarded)
                        .saturating_add(amount)
                        .min(i64::from(i32::MAX)) as i32;
                } else if action == "set" {
                    donuts.total_awarded = new_balance as i32;
                }
                donuts.updated_at = now_ms();
                crate::currency_store::save(mayhem_id, &path, &donuts)
                    .map_err(|err| err.to_string())
            })();
            match result {
                Ok(()) => affected += 1,
                Err(error) => errors.push(json!({"mayhemId": mayhem_id, "error": error})),
            }
        }
        audit(
            &state,
            &actor,
            "bulk_donuts",
            &format!(
                "action={action} amount={amount} scope={scope} targeted={targeted} affected={affected} failed={}",
                errors.len()
            ),
        );
        bulk_result(&format!("donuts_{action}"), &scope, targeted, affected, errors)
    })
    .await
}

/// POST /dashboard/api/bulk/reset-timers
/// {scope: all|selected, mayhemIds?: [...], confirm: true}
/// Reset denních friend timerů všem/vybraným (stejná logika
/// jako jednotlivý reset, jen poškozený land se nepřepisuje,
/// ale nahlásí jako chyba daného hráče).
async fn bulk_reset_timers(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    blocking(move || {
        let (scope, ids) = match bulk_targets(&state, &body) {
            Ok(targets) => targets,
            Err(response) => return response,
        };
        let targeted = ids.len();
        let mut affected = 0usize;
        let mut errors: Vec<Value> = Vec::new();
        for mayhem_id in &ids {
            let result = (|| -> Result<(), String> {
                let user = state
                    .db
                    .user_by_mayhem_id(mayhem_id)
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "player not found".to_owned())?;
                let path = user
                    .land_save_path
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| "player has no saved land".to_owned())?;
                super::admin::reset_timers_file(&state, path, mayhem_id, false)
            })();
            match result {
                Ok(()) => affected += 1,
                Err(error) => errors.push(json!({"mayhemId": mayhem_id, "error": error})),
            }
        }
        audit(
            &state,
            &actor,
            "bulk_reset_timers",
            &format!(
                "scope={scope} targeted={targeted} affected={affected} failed={}",
                errors.len()
            ),
        );
        bulk_result("reset_timers", &scope, targeted, affected, errors)
    })
    .await
}

#[derive(Deserialize)]
struct LoginsQuery {
    limit: Option<i64>,
    #[serde(rename = "mayhemId")]
    mayhem_id: Option<String>,
}

/// GET /dashboard/api/logins?limit=200&mayhemId=...
/// Přehled přihlášení hráčů do hry (kdy, kdo, IP, výsledek),
/// nejnovější první, volitelný filtr podle hráče. Bez tokenů.
async fn logins_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LoginsQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let limit = query.limit.unwrap_or(200);
    let mayhem_id = query.mayhem_id.filter(|id| !id.is_empty());
    blocking(
        move || match state.db.list_player_logins(limit, mayhem_id.as_deref()) {
            Ok(entries) => axum::Json(json!({
                "data": entries.iter().map(|e| json!({
                    "id": e.id,
                    "mayhemId": e.mayhem_id,
                    "userId": e.user_id,
                    "userName": e.user_name,
                    "ip": e.ip,
                    "method": e.method,
                    "result": e.result,
                    "created_at": e.created_at,
                })).collect::<Vec<_>>(),
            }))
            .into_response(),
            Err(err) => {
                tracing::error!(%err, "čtení přehledu přihlášení selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        },
    )
    .await
}

// --- Savefiles ---

fn currency_path(state: &AppState, user: &UserRecord) -> Option<PathBuf> {
    let mayhem_id = user.mayhem_id.as_deref()?;
    match user.currency_save_path.as_deref().filter(|p| !p.is_empty()) {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            let path = user_dir(state, mayhem_id).join(format!("{mayhem_id}.currency"));
            let _ = state
                .db
                .update_currency_save_path(mayhem_id, &path.to_string_lossy());
            Some(path)
        }
    }
}

fn land_path(state: &AppState, user: &UserRecord) -> Option<PathBuf> {
    let mayhem_id = user.mayhem_id.as_deref()?;
    match user.land_save_path.as_deref().filter(|p| !p.is_empty()) {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            let path = user_dir(state, mayhem_id).join(format!("{mayhem_id}.land"));
            let _ = state
                .db
                .update_land_save_path(mayhem_id, &path.to_string_lossy());
            Some(path)
        }
    }
}

async fn savefiles_set_donuts(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId") else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    let Some(donuts) = i64_field(&body, "donuts") else {
        return (StatusCode::BAD_REQUEST, "Missing donuts").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => {
                return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
            }
        };
        let Some(path) = currency_path(&state, &user) else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        };
        // Zapisuje donuts.txt i .currency; ostatní pole zachová.
        let mut donuts_state =
            match crate::currency_store::load(&mayhem_id, &path, state.config.starting_donuts) {
                Ok(donuts_state) => donuts_state,
                Err(err) => {
                    tracing::error!(%err, "načtení měny selhalo");
                    return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
                }
            };
        let amount = donuts.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        donuts_state.balance = amount;
        donuts_state.total_awarded = amount;
        donuts_state.updated_at = now_ms();
        match crate::currency_store::save(&mayhem_id, &path, &donuts_state) {
            Ok(()) => {
                audit(
                    &state,
                    &actor,
                    "user_set_donuts",
                    &format!("mayhemId={mayhem_id} donuts={amount}"),
                );
                (StatusCode::OK, "Donuts updated").into_response()
            }
            Err(err) => {
                tracing::error!(%err, "zápis měny selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

async fn savefiles_get(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let (page, page_size, query) = paging(&json_body(&body));
    blocking(move || match state.db.list_users(page, page_size, &query) {
        Ok(rows) => {
            let data: Vec<Value> = rows
                .iter()
                .map(|u| {
                    let donuts = currency_path(&state, u)
                        .map(|path| {
                            crate::currency_store::peek_balance(&path, state.config.starting_donuts)
                        })
                        .unwrap_or(state.config.starting_donuts);
                    json!({
                        "UserName": u.user_name,
                        "UserEmail": u.user_email,
                        "MayhemId": u.mayhem_id,
                        "DonutCount": donuts,
                    })
                })
                .collect();
            axum::Json(json!({"data": data})).into_response()
        }
        Err(err) => {
            tracing::error!(%err, "dashboard savefiles/get selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    })
    .await
}

/// Největší přijímaný import města (stejný limit jako
/// protobuf těla herního API, 50 MiB).
pub const MAX_TOWN_BYTES: usize = 52_428_800;

/// Přečte multipart formulář: pole `town` (soubor) a textová pole.
pub async fn read_town_upload(
    mut multipart: Multipart,
) -> Result<(std::collections::HashMap<String, String>, Option<Bytes>), Response> {
    let mut fields = std::collections::HashMap::new();
    let mut town = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(%err, "multipart upload selhal");
                return Err((StatusCode::BAD_REQUEST, "Upload failed").into_response());
            }
        };
        let name = field.name().unwrap_or_default().to_owned();
        match field.bytes().await {
            Ok(bytes) => {
                if name == "town" {
                    if bytes.len() > MAX_TOWN_BYTES {
                        return Err((StatusCode::PAYLOAD_TOO_LARGE, "Town file is too large")
                            .into_response());
                    }
                    town = Some(bytes);
                } else {
                    fields.insert(name, String::from_utf8_lossy(&bytes).into_owned());
                }
            }
            Err(err) => {
                tracing::warn!(%err, "čtení multipart pole selhalo");
                return Err((StatusCode::BAD_REQUEST, "Upload failed").into_response());
            }
        }
    }
    Ok((fields, town))
}

/// Ověří importované město: neprázdné a dekódovatelné jako
/// protobuf `LandMessage` (formát exportu z originálu).
/// Neplatný soubor se odmítne dřív, než se cokoli přepíše.
pub fn validate_town_bytes(bytes: &[u8]) -> Result<(), Response> {
    use prost::Message;
    if bytes.is_empty() || bytes.len() > MAX_TOWN_BYTES {
        return Err((StatusCode::BAD_REQUEST, "Invalid town file").into_response());
    }
    crate::proto::data::LandMessage::decode(bytes).map_err(|err| {
        tracing::warn!(%err, "import města odmítnut: neplatný LandMessage");
        (StatusCode::BAD_REQUEST, "Invalid town file").into_response()
    })?;
    Ok(())
}

/// Uloží importované město: nejdřív validace, pak záloha
/// původního města vedle něj (`<soubor>.bak-<unix čas>`,
/// při kolizi s příponou `-1`, `-2`, …) a atomický zápis
/// přes dočasný soubor ve stejném adresáři. Při jakémkoli
/// selhání zůstává původní město beze změny. Vrací cestu
/// k záloze, pokud původní město existovalo a nebylo prázdné.
pub fn write_town_file(
    path: &Path,
    bytes: &Bytes,
    cache: Option<(&crate::town_cache::TownCache, &str)>,
) -> Result<Option<PathBuf>, Response> {
    validate_town_bytes(bytes)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|err| {
            tracing::error!(%err, "vytvoření adresáře města selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        })?;
    }
    let internal = |err: std::io::Error, what: &str| {
        tracing::error!(%err, what, "import města selhal");
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
    };
    // Záloha původního města (jen neprázdného) před přepsáním.
    let mut backup = None;
    if path.is_file() && std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > 0 {
        let stamp = now_secs();
        let mut candidate = PathBuf::from(format!("{}.bak-{stamp}", path.display()));
        let mut suffix = 1;
        while candidate.exists() {
            candidate = PathBuf::from(format!("{}.bak-{stamp}-{suffix}", path.display()));
            suffix += 1;
        }
        std::fs::copy(path, &candidate).map_err(|err| internal(err, "záloha původního města"))?;
        backup = Some(candidate);
    }
    // Atomický zápis: dočasný soubor + rename ve stejném adresáři.
    let tmp = PathBuf::from(format!(
        "{}.import-tmp-{}",
        path.display(),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes).map_err(|err| internal(err, "zápis dočasného města"))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(internal(err, "přesun importovaného města"));
    }
    // Write-through: importované město je na disku, cache
    // drží stejné bajty (jinak by servírovala předchozí město).
    if let Some((cache, mayhem_id)) = cache {
        cache.store(mayhem_id, path, bytes);
    }
    Ok(backup)
}

pub fn export_town_file(state: &AppState, mayhem_id: &str, path: &Path) -> Response {
    // Cache při miss čte z disku, takže chyba = město chybí.
    match state.town_cache.read(mayhem_id, path) {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"town.land\"",
                ),
            ],
            bytes.to_vec(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response(),
    }
}

async fn savefiles_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let (fields, town) = match read_town_upload(multipart).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    let Some(bytes) = town else {
        return (StatusCode::BAD_REQUEST, "No town uploaded").into_response();
    };
    let Some(mayhem_id) = fields.get("mayhemId").cloned() else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => {
                return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
            }
        };
        let Some(path) = land_path(&state, &user) else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        };
        match write_town_file(&path, &bytes, Some((&state.town_cache, &mayhem_id))) {
            Ok(backup) => {
                let backup_name = backup
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                audit(
                    &state,
                    &actor,
                    "savefile_upload",
                    &format!("mayhemId={mayhem_id} backup={backup_name}"),
                );
                (StatusCode::OK, "Town uploaded").into_response()
            }
            Err(response) => response,
        }
    })
    .await
}

#[derive(Deserialize)]
struct MayhemQuery {
    #[serde(rename = "mayhemId")]
    mayhem_id: Option<String>,
}

async fn savefiles_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let Some(mayhem_id) = query.mayhem_id else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => {
                return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
            }
        };
        match user.land_save_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => {
                audit(
                    &state,
                    &actor,
                    "savefile_export",
                    &format!("mayhemId={mayhem_id}"),
                );
                export_town_file(&state, &mayhem_id, Path::new(path))
            }
            None => (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response(),
        }
    })
    .await
}

async fn savefiles_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(mayhem_id) = query.mayhem_id.filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response();
    };
    blocking(move || {
        let dir = user_dir(&state, &mayhem_id);
        if !dir.exists() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response();
        }
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {
                state.town_cache.invalidate(&mayhem_id);
                audit(
                    &state,
                    &actor,
                    "savefile_delete",
                    &format!("mayhemId={mayhem_id}"),
                );
                (StatusCode::OK, "Deleted town").into_response()
            }
            Err(err) => {
                tracing::error!(%err, "smazání města selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

// --- Logs ---

fn log_file() -> PathBuf {
    crate::logging::log_file_path()
}

fn last_log_lines(lines: usize) -> Vec<String> {
    let content = std::fs::read_to_string(log_file()).unwrap_or_default();
    let all: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = all.len().saturating_sub(lines);
    all[start..].iter().map(|l| (*l).to_owned()).collect()
}

#[derive(Deserialize)]
struct LogsQuery {
    lines: Option<usize>,
}

async fn logs_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LogsQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let lines = query.lines.unwrap_or(500).min(10_000);
    blocking(move || axum::Json(json!({"data": last_log_lines(lines)})).into_response()).await
}

struct LogStream {
    rx: tokio::sync::mpsc::Receiver<Result<axum::response::sse::Event, std::convert::Infallible>>,
}

impl futures_core::Stream for LogStream {
    type Item = Result<axum::response::sse::Event, std::convert::Infallible>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// SSE stream logů: nejdřív posledních 200 řádků, pak přírůstky
/// souboru `latest.log` (polling; zapisuje do něj tracing,
/// viz [`crate::logging`]).
async fn logs_stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        use std::io::{Read, Seek, SeekFrom};
        let mut offset: u64 = 0;
        let retry = axum::response::sse::Event::default().retry(std::time::Duration::from_secs(2));
        if tx.send(Ok(retry)).await.is_err() {
            return;
        }
        let initial = last_log_lines(200).join("\n");
        if !initial.is_empty() {
            let event = axum::response::sse::Event::default().data(json!(initial).to_string());
            if tx.send(Ok(event)).await.is_err() {
                return;
            }
        }
        if let Ok(metadata) = std::fs::metadata(log_file()) {
            offset = metadata.len();
        }
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let Ok(mut file) = std::fs::File::open(log_file()) else {
                continue;
            };
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            if len < offset {
                offset = 0;
            }
            if len == offset {
                continue;
            }
            if file.seek(SeekFrom::Start(offset)).is_err() {
                continue;
            }
            let mut chunk = String::new();
            if file.read_to_string(&mut chunk).is_err() {
                continue;
            }
            offset = len;
            let chunk = chunk.trim_end_matches('\n').to_owned();
            if chunk.is_empty() {
                continue;
            }
            let event = axum::response::sse::Event::default().data(json!(chunk).to_string());
            if tx.send(Ok(event)).await.is_err() {
                return;
            }
        }
    });
    axum::response::sse::Sse::new(LogStream { rx })
        .keep_alive(
            axum::response::sse::KeepAlive::new()
                .interval(std::time::Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

/// SSE stream živé konzole (`/dashboard/console`): nejdřív
/// snapshot ring bufferu (posledních 500 řádků), pak nové
/// řádky z tracing layeru v reálném čase (viz
/// [`crate::logging::ConsoleHub`]). Každý řádek je JSON
/// `{seq, level, text}`; pomalý klient dostane událost
/// `lagged` s počtem vynechaných řádků a stream pokračuje –
/// logování na nikoho nečeká. Jen přihlášený účet
/// dashboardu (admin i moderátor, jako stránka Logů),
/// nebo `x-admin-key`.
async fn console_stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let (snapshot, mut rx) = state.console.subscribe();
    let (tx, stream_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        let retry = axum::response::sse::Event::default().retry(std::time::Duration::from_secs(2));
        if tx.send(Ok(retry)).await.is_err() {
            return;
        }
        for line in snapshot {
            let event = axum::response::sse::Event::default().data(json!(line).to_string());
            if tx.send(Ok(event)).await.is_err() {
                return;
            }
        }
        loop {
            match rx.recv().await {
                Ok(line) => {
                    let event = axum::response::sse::Event::default().data(json!(line).to_string());
                    if tx.send(Ok(event)).await.is_err() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(dropped)) => {
                    let event = axum::response::sse::Event::default()
                        .event("lagged")
                        .data(json!({ "dropped": dropped }).to_string());
                    if tx.send(Ok(event)).await.is_err() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    axum::response::sse::Sse::new(LogStream { rx: stream_rx })
        .keep_alive(
            axum::response::sse::KeepAlive::new()
                .interval(std::time::Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

async fn logs_clear(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let audit_line = format!("[{}] Logs cleared by admin\n", now_secs());
        if let Err(err) = std::fs::write(log_file(), &audit_line) {
            tracing::error!(%err, "vyčištění logu selhalo");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        audit(&state, &actor, "logs_clear", "");
        axum::Json(json!({
            "message": "Cleared logs",
            "stdoutIsTTY": false,
            "data": last_log_lines(500),
            "cleared": true,
        }))
        .into_response()
    })
    .await
}

// --- Config ---

const SECRET_CONFIG_FIELDS: [&str; 5] = [
    "admin_key",
    "jwt_secret",
    "tsto_api_key",
    "smtp_pass",
    "backup_remote_password",
];

async fn config_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    blocking(move || {
        let mut value = serde_json::to_value(&*state.config).unwrap_or_else(|_| json!({}));
        if let Some(object) = value.as_object_mut() {
            for field in SECRET_CONFIG_FIELDS {
                if object.contains_key(field) {
                    object.insert(field.to_owned(), json!(""));
                }
            }
        }
        axum::Json(value).into_response()
    })
    .await
}

async fn config_update(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let updates = json_body(&body);
    blocking(move || {
        // Základ je aktuální soubor (ne env overrides), aby se
        // tajemství z prostředí nezapsala na disk.
        let mut merged = std::fs::read_to_string(&*state.config_path)
            .ok()
            .and_then(|text| toml::from_str::<Config>(&text).ok())
            .and_then(|config| serde_json::to_value(config).ok())
            .unwrap_or_else(|| serde_json::to_value(&*state.config).unwrap_or_else(|_| json!({})));
        let (Some(target), Some(source)) = (merged.as_object_mut(), updates.as_object()) else {
            return (StatusCode::BAD_REQUEST, "Invalid config").into_response();
        };
        // Jen názvy změněných klíčů pro audit log, nikdy hodnoty
        // (mohou to být tajemství).
        let mut changed_keys: Vec<String> = Vec::new();
        for (key, value) in source {
            if !target.contains_key(key) {
                continue;
            }
            if SECRET_CONFIG_FIELDS.contains(&key.as_str())
                && value.as_str().is_some_and(str::is_empty)
            {
                continue;
            }
            changed_keys.push(key.clone());
            target.insert(key.clone(), value.clone());
        }
        changed_keys.sort();
        let config: Config = match serde_json::from_value(merged) {
            Ok(config) => config,
            Err(err) => {
                tracing::warn!(%err, "neplatná konfigurace z dashboardu");
                return (StatusCode::BAD_REQUEST, "Invalid config").into_response();
            }
        };
        match config.save(&state.config_path) {
            Ok(()) => {
                tracing::info!("konfigurace upravena z dashboardu (platí po restartu)");
                audit(
                    &state,
                    &actor,
                    "config_update",
                    &format!("keys={}", changed_keys.join(",")),
                );
                (StatusCode::OK, "Updated config").into_response()
            }
            Err(err) => {
                tracing::error!(%err, "uložení konfigurace selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

async fn config_restart(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            tracing::error!(%err, "restart: nelze zjistit cestu k binárce");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    audit(&state, &actor, "server_restart", "");
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        tracing::info!("restartuji server z dashboardu");
        match std::process::Command::new(&exe).args(&args).spawn() {
            Ok(_) => std::process::exit(0),
            Err(err) => tracing::error!(%err, "restart: spuštění nové instance selhalo"),
        }
    });
    (StatusCode::OK, "Restarting server").into_response()
}

// --- Autoupdater (admin) ---

async fn update_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    axum::Json(serde_json::to_value(state.updater.snapshot()).unwrap_or_else(|_| json!({})))
        .into_response()
}

/// Ruční kontrola aktualizací (běží na pozadí, stav přes /update/status).
async fn update_check(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    audit(&state, &actor, "update_check", "");
    tokio::spawn(async move {
        crate::updater::check(&state, false).await;
    });
    (
        StatusCode::ACCEPTED,
        axum::Json(json!({"message": "Checking for updates"})),
    )
        .into_response()
}

/// Ruční instalace nejnovější verze + restart (běží na pozadí).
async fn update_apply(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    audit(&state, &actor, "update_apply", "");
    tokio::spawn(async move {
        crate::updater::install_latest(&state).await;
    });
    (
        StatusCode::ACCEPTED,
        axum::Json(json!({"message": "Installing update, server will restart"})),
    )
        .into_response()
}

// --- Friends (userToken cookie) ---

fn friend_user(state: &AppState, headers: &HeaderMap) -> Option<UserRecord> {
    let token = cookie_value(headers, "userToken")?;
    state.db.user_by_access_token(&token).ok().flatten()
}

fn friend_json(state: &AppState, user: &UserRecord) -> Value {
    let online = user
        .user_id
        .as_ref()
        .is_some_and(|id| state.sessions.get_session(&id.to_string()).is_some());
    json!({
        "mayhemId": user.mayhem_id,
        "userId": user.user_id,
        "username": user.user_name,
        "lastActive": user.last_played_time,
        "isOnline": online,
        "avatarUrl": if state.config.avatars_enabled {
            user.mayhem_id.as_ref().map(|id| format!("/avatar/{id}"))
        } else {
            None
        },
    })
}

async fn friends_debug_all_users(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // Originál přijímal jakýkoli token bez ověření – bezpečnostní
    // díra; tady vyžadujeme admina (viz README).
    if !is_admin(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "Not authenticated"})),
        )
            .into_response();
    }
    blocking(move || match state.db.list_users(1, 100, "") {
        Ok(rows) => {
            let users: Vec<Value> = rows
                .iter()
                .map(|u| {
                    json!({
                        "MayhemId": u.mayhem_id,
                        "UserId": u.user_id,
                        "UserName": u.user_name,
                    })
                })
                .collect();
            axum::Json(json!({"users": users, "count": users.len()})).into_response()
        }
        Err(err) => {
            tracing::error!(%err, "friends/debug selhal");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "Internal error"})),
            )
                .into_response()
        }
    })
    .await
}

async fn friends_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let username = str_field(&body, "username").unwrap_or_default();
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        match state.db.search_user_by_name(&username, &my_mayhem) {
            Ok(Some(found)) => {
                let found_mayhem = found.mayhem_id.clone().unwrap_or_default();
                let status = state
                    .db
                    .friend_status(&my_mayhem, &found_mayhem)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "none".to_owned());
                axum::Json(json!({
                    "found": true,
                    "user": {
                        "mayhemId": found.mayhem_id,
                        "userId": found.user_id,
                        "username": found.user_name,
                        "avatarUrl": if state.config.avatars_enabled {
                            found.mayhem_id.as_ref().map(|id| format!("/avatar/{id}"))
                        } else {
                            None
                        },
                    },
                    "relationshipStatus": status,
                }))
                .into_response()
            }
            Ok(None) => {
                axum::Json(json!({"found": false, "message": "User not found"})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "friends/search selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_send_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(target) = str_field(&body, "targetMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing targetMayhemId"}))
                .into_response();
        };
        if let Ok(Some(status)) = state.db.friend_status(&my_mayhem, &target) {
            return axum::Json(json!({
                "success": false,
                "message": format!("Already {status}"),
            }))
            .into_response();
        }
        match state
            .db
            .insert_friend(&my_mayhem, &target, "pending", now_secs())
        {
            Ok(()) => axum::Json(json!({
                "success": true,
                "message": "Friend request sent",
            }))
            .into_response(),
            Err(err) => {
                tracing::error!(%err, "friends/send-request selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_accept_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(from) = str_field(&body, "fromMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing fromMayhemId"}))
                .into_response();
        };
        let _ = state.db.accept_invitation(&from, &my_mayhem);
        let _ = state
            .db
            .insert_friend_ignore(&my_mayhem, &from, "accepted", now_secs());
        axum::Json(json!({
            "success": true,
            "message": "Friend request accepted",
        }))
        .into_response()
    })
    .await
}

async fn friends_reject_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(from) = str_field(&body, "fromMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing fromMayhemId"}))
                .into_response();
        };
        let _ = state.db.delete_friend(&from, &my_mayhem, "pending");
        axum::Json(json!({
            "success": true,
            "message": "Friend request rejected",
        }))
        .into_response()
    })
    .await
}

async fn friends_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        match state.db.dashboard_friends(&my_mayhem, "accepted", false) {
            Ok(rows) => {
                let friends: Vec<Value> = rows.iter().map(|u| friend_json(&state, u)).collect();
                axum::Json(json!({"success": true, "friends": friends})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "friends/list selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_pending(state: AppState, headers: HeaderMap, inbound: bool) -> Response {
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        match state.db.dashboard_friends(&my_mayhem, "pending", inbound) {
            Ok(rows) => {
                let pending: Vec<Value> = rows.iter().map(|u| friend_json(&state, u)).collect();
                axum::Json(json!({"success": true, "pending": pending})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "friends/pending selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_pending_sent(State(state): State<AppState>, headers: HeaderMap) -> Response {
    friends_pending(state, headers, false).await
}

async fn friends_pending_received(State(state): State<AppState>, headers: HeaderMap) -> Response {
    friends_pending(state, headers, true).await
}

async fn friends_remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(friend) = str_field(&body, "friendMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing friendMayhemId"}))
                .into_response();
        };
        let _ = state.db.delete_friend_both_ways(&my_mayhem, &friend);
        axum::Json(json!({
            "success": true,
            "message": "Friend removed",
        }))
        .into_response()
    })
    .await
}

// --- Backups (modul 24) ---

/// Seznam záloh + statistiky jako `getBackupStats` originálu.
async fn backups_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        let backups = state.backups.list_backups();
        let total_size: u64 = backups.iter().map(|b| b.size).sum();
        let last = state
            .backups
            .last_backup_ms()
            .or_else(|| backups.first().map(|b| b.timestamp));
        let next = (state.backups.interval_ms() > 0)
            .then(|| last.map(|at| at + state.backups.interval_ms() as i64))
            .flatten();
        axum::Json(json!({
            "backupCount": backups.len(),
            "totalSize": total_size,
            "formattedTotalSize": crate::backup::format_bytes(total_size),
            "lastBackupTime": last,
            "nextBackupTime": next,
            "backups": backups.iter().map(|b| json!({
                "name": b.name,
                "created": b.created,
                "size": b.size,
                "formattedSize": crate::backup::format_bytes(b.size),
                "reason": b.reason,
                "files": b.files,
                "timestamp": b.timestamp,
            })).collect::<Vec<_>>(),
        }))
        .into_response()
    })
    .await
}

async fn backups_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let reason = str_field(&json_body(&body), "reason").unwrap_or_else(|| "manual".to_owned());
    blocking(move || {
        // WAL checkpoint, aby users.db v archivu byla konzistentní.
        if let Err(err) = state.db.checkpoint() {
            tracing::warn!(%err, "WAL checkpoint před zálohou selhal");
        }
        match state.backups.create_backup(&reason) {
            Ok(backup) => {
                audit(
                    &state,
                    &actor,
                    "backup_create",
                    &format!("name={} reason={reason}", backup.name),
                );
                // Best-effort upload mimo server na pozadí;
                // odpověď ani lokální zálohu neovlivní.
                crate::backup_remote::spawn_after_backup_created(
                    &state,
                    &actor.actor,
                    actor.role_str(),
                    &backup.name,
                );
                axum::Json(json!({
                    "success": true,
                    "message": "Backup created successfully",
                    "backup": backup,
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, "vytvoření zálohy selhalo");
                crate::backup_remote::report_backup_failure(
                    &state,
                    &actor.actor,
                    actor.role_str(),
                    "ruční záloha z dashboardu",
                    &err.to_string(),
                );
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Failed to create backup"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn backups_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(name) = str_field(&json_body(&body), "backupName") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "Backup name required"})),
        )
            .into_response();
    };
    blocking(move || match state.backups.delete_backup(&name) {
        Ok(true) => {
            audit(&state, &actor, "backup_delete", &format!("name={name}"));
            axum::Json(json!({
                "success": true,
                "message": format!("Backup {name} deleted"),
            }))
            .into_response()
        }
        Ok(false) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error": "Failed to delete backup"})),
        )
            .into_response(),
        Err(err) => {
            tracing::error!(%err, "smazání zálohy selhalo");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response()
        }
    })
    .await
}

async fn backups_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(name) = str_field(&json_body(&body), "backupName") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "Backup name required"})),
        )
            .into_response();
    };
    let audit_state = state.clone();
    let audit_name = name.clone();
    // Write zámek: ostatní požadavky mezitím čekají v middleware,
    // takže nikdo nepíše do dat ani databáze během výměny.
    let _guard = state.maintenance.write().await;
    let result = tokio::task::spawn_blocking(move || {
        state.db.checkpoint().ok();
        let restored = state.backups.restore_backup(&name);
        // Po obnově (i neúspěšné) se mohlo změnit cokoli –
        // cache měst se vyčistí a načte se znovu z disku.
        state.town_cache.clear();
        restored?;
        state.db.reopen().map_err(|err| {
            crate::backup::BackupError::Io(std::io::Error::other(err.to_string()))
        })?;
        state.sessions.clear_all();
        Ok::<(), crate::backup::BackupError>(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            // Audit až po obnově, aby záznam skončil v obnovené
            // databázi (jinak by ho restore přepsal).
            audit(
                &audit_state,
                &actor,
                "backup_restore",
                &format!("name={audit_name}"),
            );
            axum::Json(json!({
                "success": true,
                "message": "Restore completed successfully",
            }))
            .into_response()
        }
        Ok(Err(err)) => {
            tracing::error!(%err, "obnova zálohy selhala");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"success": false, "error": err.to_string()})),
            )
                .into_response()
        }
        Err(err) => {
            tracing::error!(%err, "restore task selhal");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"success": false, "error": "Internal error"})),
            )
                .into_response()
        }
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/players/current", get(players_current))
        .route("/players/count", get(players_count))
        .route("/players/statistics", get(players_statistics))
        .route("/general/statistics", get(general_statistics))
        .route("/general/start", post(general_start))
        .route("/general/stop", post(general_stop))
        .route("/event/set", post(event_set))
        .route("/event/get", get(event_get))
        .route(
            "/event/schedules",
            get(event_schedules_list).post(event_schedules_create),
        )
        .route("/event/schedules/delete", post(event_schedules_delete))
        .route("/event/schedules/toggle", post(event_schedules_toggle))
        .route("/stats", get(stats_daily))
        .route("/users/get", post(users_get))
        .route("/users/update", post(users_update))
        .route("/users/delete", post(users_delete))
        .route("/users/ban", post(users_ban))
        .route("/users/whitelist", post(users_whitelist))
        .route("/bulk/donuts", post(bulk_donuts))
        .route("/bulk/reset-timers", post(bulk_reset_timers))
        .route("/logins", get(logins_list))
        .route("/savefiles/setDonuts", post(savefiles_set_donuts))
        .route("/savefiles/get", post(savefiles_get))
        .route("/savefiles/upload", post(savefiles_upload))
        .route("/savefiles/export", get(savefiles_export))
        .route("/savefiles/delete", post(savefiles_delete))
        .route("/logs", get(logs_get))
        .route("/logs/stream", get(logs_stream))
        .route("/console/stream", get(console_stream))
        .route("/logs/clear", post(logs_clear))
        .route("/config/get", get(config_get))
        .route("/config/update", post(config_update))
        .route("/config/restart", post(config_restart))
        .route("/tsto/handshake", post(tsto_handshake))
        .route("/update/status", get(update_status))
        .route("/update/check", post(update_check))
        .route("/update/apply", post(update_apply))
        .route("/friends/debug/all-users", get(friends_debug_all_users))
        .route("/friends/search", post(friends_search))
        .route("/friends/send-request", post(friends_send_request))
        .route("/friends/accept-request", post(friends_accept_request))
        .route("/friends/reject-request", post(friends_reject_request))
        .route("/friends/list", get(friends_list))
        .route("/friends/pending-sent", get(friends_pending_sent))
        .route("/friends/pending-received", get(friends_pending_received))
        .route("/friends/remove", post(friends_remove))
        .route("/backups/list", get(backups_list))
        .route("/backups/create", post(backups_create))
        .route("/backups/delete", post(backups_delete))
        .route("/backups/restore", post(backups_restore))
        .layer(axum::extract::DefaultBodyLimit::max(52_428_800))
}
