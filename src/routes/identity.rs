//! Modul 19 · Identity proxy.
//!
//! Náhrada za `src/routes/proxyRoutes/identity/identity.controller.js`.
//! Jde o lokální emulaci EA identity služeb (personas, geo/age, links,
//! progreg code, pozvánky), ne o skutečnou proxy – ven volá jen
//! progreg/code, a to jen když je zapnutá TSTO API (reqwest) nebo
//! SMTP (lettre). Mountováno pod `/proxy/identity` jako originál
//! (včetně `//proxy/...`, které normalizuje middleware v app.rs).

use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use rand::RngExt;
use serde_json::{Value, json};

use super::common::{blocking, internal_error, iso8601_utc, now_ms, now_secs};
use crate::app::AppState;
use crate::db::UserRecord;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/pids//personas", get(no_mediator))
        .route("/pids/{who}/personas", get(personas_by_pid))
        .route("/pids/me/personas/{who}", get(persona_me))
        .route("/personas", get(search_personas))
        .route("/geoagerequirements", get(geo_age_requirements))
        .route("/progreg/code", post(progreg_code))
        .route("/links", get(links))
        .route("/invitations/inbound", get(invitations_inbound))
        .route("/invitations/outbound", get(invitations_outbound))
        .route("/invitations", post(send_invitation))
        .route("/friends/inviteFriend", post(invite_friend))
        .route("/friends/confirmInvitation", post(confirm_invitation))
        .route("/friends/deleteFriend", post(delete_friend))
        .route("/friends/{*rest}", any(unknown_friend_endpoint))
}

fn message(status: StatusCode, text: &str) -> Response {
    (status, axum::Json(json!({ "message": text }))).into_response()
}

fn error_json(status: StatusCode, text: &str) -> Response {
    (status, axum::Json(json!({ "error": text }))).into_response()
}

/// Bearer token z Authorization hlavičky. Originál na chybějící
/// hlavičce spadl; tady vracíme zamýšlené 400.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.split(' ').nth(1)?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

/// Token pozvánkových endpointů originálu (v tomto pořadí).
fn invitation_token(headers: &HeaderMap) -> Option<String> {
    for name in [
        "nucleus_token",
        "mh_auth_params",
        "authorization",
        "x-auth-token",
    ] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok())
            && !value.is_empty()
        {
            // Authorization může být "Bearer <token>".
            return Some(value.strip_prefix("Bearer ").unwrap_or(value).to_owned());
        }
    }
    None
}

fn persona_json(user: &UserRecord, anonymous: bool) -> Value {
    let name = user.user_name.clone().unwrap_or_else(|| "user".to_owned());
    let mut persona = json!({
        "dateCreated": "2024-12-12T15:42Z",
        "displayName": name,
        "isVisible": true,
        "lastAuthenticated": "",
        "name": name,
        "namespaceName": if user.user_email.is_some() { "cem_ea_id" } else { "gsp-redcrow-simpsons4" },
        "personaId": user.user_id,
        "pidId": user.user_id,
        "showPersona": "EVERYONE",
        "status": "ACTIVE",
        "statusReasonCode": "",
    });
    if anonymous {
        persona["anonymousId"] = json!("user");
    }
    persona
}

/// Společná kontrola personas endpointů: token musí patřit uživateli.
fn checked_user(state: &AppState, headers: &HeaderMap, who: &str) -> Result<UserRecord, Response> {
    let Some(token) = bearer_token(headers) else {
        return Err(message(StatusCode::BAD_REQUEST, "No Authorization Header"));
    };
    let user = match state.db.user_by_user_id(who) {
        Ok(Some(user)) => user,
        Ok(None) => {
            return Err(message(
                StatusCode::BAD_REQUEST,
                "No user could be found with that UserId",
            ));
        }
        Err(err) => {
            tracing::error!(%err, who, "dotaz na uživatele selhal");
            return Err(internal_error());
        }
    };
    if user.user_access_token.as_deref() != Some(token.as_str()) {
        return Err(message(StatusCode::BAD_REQUEST, "Tokens do not match"));
    }
    Ok(user)
}

async fn no_mediator() -> Response {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({ "error": "not_found", "error_description": "no mediator found" })),
    )
        .into_response()
}

async fn personas_by_pid(
    State(state): State<AppState>,
    AxumPath(who): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || match checked_user(&state, &headers, &who) {
        Ok(user) => (
            StatusCode::OK,
            axum::Json(json!({ "personas": { "persona": [persona_json(&user, false)] } })),
        )
            .into_response(),
        Err(response) => response,
    })
    .await
}

async fn persona_me(
    State(state): State<AppState>,
    AxumPath(who): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || match checked_user(&state, &headers, &who) {
        Ok(user) => (
            StatusCode::OK,
            axum::Json(json!({ "persona": persona_json(&user, true) })),
        )
            .into_response(),
        Err(response) => response,
    })
    .await
}

async fn search_personas(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        let Some(display_name) = query.get("displayName").filter(|v| !v.is_empty()) else {
            return message(StatusCode::BAD_REQUEST, "Missing displayName");
        };
        let wildcard = display_name.contains('*');
        let value = if wildcard {
            display_name.replace('*', "%")
        } else {
            display_name.clone()
        };
        let users = match state.db.search_personas(&value, wildcard) {
            Ok(users) => users,
            Err(err) => {
                tracing::error!(%err, "hledání person selhalo");
                return internal_error();
            }
        };
        let personas: Vec<Value> = users
            .iter()
            .map(|user| {
                let user_id = user.user_id.map(|id| id.to_string()).unwrap_or_default();
                let mayhem_id = user.mayhem_id.clone().unwrap_or_else(|| user_id.clone());
                let name = user
                    .user_name
                    .clone()
                    .or_else(|| user.user_email.clone());
                json!({
                    "dateCreated": iso8601_utc(now_secs()),
                    "displayName": name,
                    "isVisible": true,
                    "lastAuthenticated": "",
                    "name": name,
                    "namespaceName": if user.user_email.is_some() { "cem_ea_id" } else { "gsp-redcrow-simpsons4" },
                    "personaId": user_id,
                    "pidId": user_id,
                    "showPersona": "EVERYONE",
                    "status": "ACTIVE",
                    "statusReasonCode": "",
                    "userId": user_id,
                    "mayhemId": mayhem_id,
                    "accountId": user_id,
                })
            })
            .collect();
        (
            StatusCode::OK,
            axum::Json(json!({ "personas": { "persona": personas } })),
        )
            .into_response()
    })
    .await
}

async fn geo_age_requirements(State(state): State<AppState>) -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({
            "geoAgeRequirements": {
                "country": state.config.geo_country,
                "minAgeWithConsent": state.config.geo_min_age_with_consent,
                "minLegalContactAge": state.config.geo_min_legal_contact_age,
                "minLegalRegAge": state.config.geo_min_legal_reg_age,
            }
        })),
    )
        .into_response()
}

async fn links(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        let Some(token) = bearer_token(&headers) else {
            return message(StatusCode::BAD_REQUEST, "No Authorization Header");
        };
        let user = match state.db.user_by_access_token(&token) {
            Ok(Some(user)) => user,
            Ok(None) => return message(StatusCode::BAD_REQUEST, "Invalid token"),
            Err(err) => {
                tracing::error!(%err, "dotaz na uživatele podle tokenu selhal");
                return internal_error();
            }
        };
        (
            StatusCode::OK,
            axum::Json(json!({
                "pidGamePersonaMappings": {
                    "pidGamePersonaMapping": [{
                        "newCreated": false,
                        "personaId": user.user_id,
                        "personaNamespace": query
                            .get("personaNamespace")
                            .cloned()
                            .unwrap_or_else(|| "gsp-redcrow-simpsons4".to_owned()),
                        "pidGamePersonaMappingId": user.user_id,
                        "pidId": user.user_id,
                        "status": "ACTIVE",
                    }]
                }
            })),
        )
            .into_response()
    })
    .await
}

/// POST /progreg/code – ověřovací kód e-mailem (TSTO API / SMTP).
/// Bez zapnutého odesílání jen validuje a vrací 200 jako originál.
async fn progreg_code(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = bearer_token(&headers) else {
        return message(StatusCode::BAD_REQUEST, "No Authorization Header");
    };
    let parsed: Value = match serde_json::from_slice(body.trim_ascii()) {
        Ok(value) => value,
        Err(_) => return message(StatusCode::BAD_REQUEST, "Invalid JSON"),
    };
    if parsed.get("codeType").and_then(Value::as_str) != Some("EMAIL") {
        return message(StatusCode::BAD_REQUEST, "Invalid codeType");
    }
    let Some(email) = parsed
        .get("email")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
    else {
        return message(StatusCode::BAD_REQUEST, "Missing Field: email");
    };

    // Validace tokenu a e-mailu v DB (blokující).
    let check_state = state.clone();
    let check_email = email.clone();
    let valid = tokio::task::spawn_blocking(move || {
        let token_ok = matches!(check_state.db.user_by_access_token(&token), Ok(Some(_)));
        let email_ok = matches!(check_state.db.user_by_email(&check_email), Ok(Some(_)));
        (token_ok, email_ok)
    })
    .await
    .unwrap_or((false, false));
    if !valid.0 {
        return message(StatusCode::BAD_REQUEST, "Invalid token");
    }
    if !valid.1 {
        return message(StatusCode::BAD_REQUEST, "Invalid email");
    }

    if state.config.use_tsto_api {
        send_code_via_tsto(&state, &email).await;
    } else if state.config.use_smtp {
        send_code_via_smtp(&state, &email).await;
    }
    (StatusCode::OK, "").into_response()
}

pub(crate) async fn send_code_via_tsto(state: &AppState, email: &str) {
    let client = reqwest::Client::new();
    let result = client
        .post("https://api.tsto.app/api/auth/sendCode")
        .query(&[
            ("apikey", state.config.tsto_api_key.as_str()),
            ("emailAddress", email),
            ("teamName", state.config.tsto_api_team.as_str()),
        ])
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await;
    match result {
        Ok(response) => match response.json::<Value>().await {
            Ok(data) => {
                if let Some(code) = data.get("code").and_then(|c| {
                    c.as_i64()
                        .or_else(|| c.as_str().and_then(|s| s.parse().ok()))
                }) {
                    let db = state.db.clone();
                    let email = email.to_owned();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(err) = db.update_cred_by_email(&email, code) {
                            tracing::error!(%err, "uložení ověřovacího kódu selhalo");
                        }
                    })
                    .await;
                }
            }
            Err(err) => tracing::error!(%err, "TSTO API vrátila neplatnou odpověď"),
        },
        Err(err) => tracing::error!(%err, "volání TSTO API selhalo"),
    }
}

pub(crate) async fn send_code_via_smtp(state: &AppState, email: &str) {
    use lettre::message::header::ContentType;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

    let code: i64 = rand::rng().random_range(10_000..=99_999);
    // Originál ukládal kód ještě před odesláním.
    {
        let db = state.db.clone();
        let email_owned = email.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(err) = db.update_cred_by_email(&email_owned, code) {
                tracing::error!(%err, "uložení ověřovacího kódu selhalo");
            }
        })
        .await;
    }

    let message = Message::builder()
        .from(match state.config.smtp_user.parse() {
            Ok(mailbox) => mailbox,
            Err(err) => {
                tracing::error!(%err, "neplatný smtp_user v konfiguraci");
                return;
            }
        })
        .to(match email.parse() {
            Ok(mailbox) => mailbox,
            Err(err) => {
                tracing::error!(%err, "neplatný e-mail příjemce");
                return;
            }
        })
        .subject(format!(
            "Verification Code For The Simpsons: Tapped Out - {code}"
        ))
        .header(ContentType::TEXT_PLAIN)
        .body(format!("Your Code: {code}"));
    let message = match message {
        Ok(message) => message,
        Err(err) => {
            tracing::error!(%err, "sestavení ověřovacího e-mailu selhalo");
            return;
        }
    };

    let credentials = Credentials::new(
        state.config.smtp_user.clone(),
        state.config.smtp_pass.clone(),
    );
    let builder = if state.config.smtp_secure {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&state.config.smtp_host)
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&state.config.smtp_host)
    };
    let mailer = match builder {
        Ok(builder) => builder
            .port(state.config.smtp_port)
            .credentials(credentials)
            .build(),
        Err(err) => {
            tracing::error!(%err, "nastavení SMTP transportu selhalo");
            return;
        }
    };
    if let Err(err) = mailer.send(message).await {
        tracing::error!(%err, "odeslání ověřovacího e-mailu selhalo");
    }
}

/// Vlastník podle tokenu pozvánkových endpointů.
fn invitation_owner(state: &AppState, headers: &HeaderMap) -> Result<UserRecord, Response> {
    let Some(token) = invitation_token(headers) else {
        return Err(error_json(StatusCode::UNAUTHORIZED, "No auth token"));
    };
    match state.db.user_by_access_token(&token) {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(error_json(StatusCode::UNAUTHORIZED, "Invalid token")),
        Err(err) => {
            tracing::error!(%err, "dotaz na vlastníka tokenu selhal");
            Err(internal_error())
        }
    }
}

fn invitations_response(entries: Vec<crate::db::FriendEntry>) -> Response {
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            json!({
                // Originál: (createdAt * 1000) * 1000 (mikrosekundy).
                "timestamp": entry.created_at * 1_000_000,
                "userId": entry.mayhem_id,
                "dateTime": iso8601_utc(entry.created_at),
                "inviteTags": { "invite_surface": "unknown" },
                "userType": "NUCLEUS_USER",
                "displayName": entry.user_name,
                "personaId": entry.mayhem_id,
                "nickName": entry.user_name,
            })
        })
        .collect();
    let size = entries.len();
    (
        StatusCode::OK,
        axum::Json(json!({
            "entries": entries,
            "pagingInfo": { "size": size, "offset": 0, "totalSize": size },
        })),
    )
        .into_response()
}

async fn invitations_inbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let mayhem_id = owner.mayhem_id.unwrap_or_default();
        match state.db.inbound_invitations(&mayhem_id) {
            Ok(entries) => invitations_response(entries),
            Err(err) => {
                tracing::error!(%err, "načtení příchozích pozvánek selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

async fn invitations_outbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let mayhem_id = owner.mayhem_id.unwrap_or_default();
        match state.db.outbound_invitations(&mayhem_id) {
            Ok(entries) => invitations_response(entries),
            Err(err) => {
                tracing::error!(%err, "načtení odchozích pozvánek selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

/// ID cíle z JSON těla, pole jako v originálu (v tomto pořadí).
fn body_id(body: &Value, fields: &[&str]) -> Option<String> {
    for field in fields {
        match body.get(field) {
            Some(Value::String(value)) if !value.is_empty() => return Some(value.clone()),
            Some(Value::Number(value)) => return Some(value.to_string()),
            _ => {}
        }
    }
    None
}

fn parse_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

/// Vytvoří pending pozvánku, pokud neexistuje. Vrací status.
fn create_invitation(state: &AppState, from_id: &str, to_id: &str) -> Result<String, Response> {
    match state.db.friend_status(from_id, to_id) {
        Ok(Some(status)) => Ok(status),
        Ok(None) => {
            state
                .db
                .insert_friend(from_id, to_id, "pending", now_ms() / 1000)
                .map_err(|err| {
                    tracing::error!(%err, "vytvoření pozvánky selhalo");
                    error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
                })?;
            Ok("pending".to_owned())
        }
        Err(err) => {
            tracing::error!(%err, "kontrola existující pozvánky selhala");
            Err(error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err.to_string(),
            ))
        }
    }
}

async fn send_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let from_id = owner
            .mayhem_id
            .clone()
            .unwrap_or_else(|| owner.user_id.unwrap_or_default().to_string());
        let body = parse_body(&body);
        let Some(to_id) = body_id(
            &body,
            &[
                "toId",
                "friendMayhemId",
                "targetId",
                "personaId",
                "recipientId",
            ],
        ) else {
            return error_json(StatusCode::BAD_REQUEST, "Missing target friend ID");
        };
        match create_invitation(&state, &from_id, &to_id) {
            Ok(status) => (
                StatusCode::OK,
                axum::Json(json!({ "success": true, "status": status })),
            )
                .into_response(),
            Err(response) => response,
        }
    })
    .await
}

async fn invite_friend(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let from_id = owner
            .mayhem_id
            .clone()
            .unwrap_or_else(|| owner.user_id.unwrap_or_default().to_string());
        let body = parse_body(&body);
        let Some(to_id) = body_id(
            &body,
            &["toId", "targetId", "friendId", "personaId", "userId"],
        ) else {
            return error_json(StatusCode::BAD_REQUEST, "Missing target friend ID");
        };
        match create_invitation(&state, &from_id, &to_id) {
            Ok(status) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/xml")],
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FriendInvitationResponse>\n  <resultCode>0</resultCode>\n  <success>true</success>\n  <status>{status}</status>\n</FriendInvitationResponse>"
                ),
            )
                .into_response(),
            Err(response) => response,
        }
    })
    .await
}

async fn confirm_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let user_id = owner
            .mayhem_id
            .clone()
            .unwrap_or_else(|| owner.user_id.unwrap_or_default().to_string());
        let body = parse_body(&body);
        let Some(from_id) = body_id(&body, &["fromId", "senderId", "friendId"]) else {
            return error_json(StatusCode::BAD_REQUEST, "Missing sender ID");
        };
        match state
            .db
            .set_friend_status_both_ways(&from_id, &user_id, "accepted")
        {
            Ok(_) => (
                StatusCode::OK,
                axum::Json(json!({ "success": true, "status": "accepted" })),
            )
                .into_response(),
            Err(err) => {
                tracing::error!(%err, "přijetí pozvánky selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

async fn delete_friend(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let user_id = owner
            .mayhem_id
            .clone()
            .unwrap_or_else(|| owner.user_id.unwrap_or_default().to_string());
        let body = parse_body(&body);
        let Some(friend_id) = body_id(&body, &["friendId", "targetId", "personaId"]) else {
            return error_json(StatusCode::BAD_REQUEST, "Missing friend ID");
        };
        match state.db.delete_friend_both_ways(&user_id, &friend_id) {
            Ok(_) => (StatusCode::OK, axum::Json(json!({ "success": true }))).into_response(),
            Err(err) => {
                tracing::error!(%err, "smazání přítele selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

async fn unknown_friend_endpoint() -> Response {
    error_json(StatusCode::NOT_FOUND, "Not found")
}
