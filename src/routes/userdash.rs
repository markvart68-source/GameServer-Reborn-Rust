//! Modul 22 · User dashboard.
//!
//! Náhrada za `src/routes/dashboardRoutes/userdash.controller.js`
//! a Pug šablony `views/user-dashboard` (askama šablony
//! v `templates/userdash/`). Cesty kompatibilní: `/userdash`,
//! `/userdash/login`, `/userdash/signup` a `/userdash/api/*`
//! (sdílené dashboard API včetně friends se mountuje také sem).
//!
//! Přihlášení: e-mail + ověřovací kód (cookie `userToken`
//! s `UserAccessToken`, HttpOnly, SameSite=Strict). Odchylka od
//! originálu: kód se kontroluje, když je zapnuté SMTP **nebo**
//! TSTO API (originál při samotném TSTO kód nekontroloval).
//! Bez obojího se kód neposílá ani nekontroluje, jako v originálu
//! – pro veřejný provoz proto SMTP/TSTO zapněte.
//!
//! Vzhled a jazyk sdílí s admin dashboardem: karty na pevném
//! pozadí (obrázek jen jako banner s překryvem), čeština/
//! angličtina a světlý/tmavý režim přes cookies `dash_lang`
//! a `dash_theme` (viz [`super::dashboard_ui`]).

use askama::Template;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Multipart, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use rand::RngExt;
use serde_json::{Value, json};

use super::common::blocking;
use super::dashboard::{cookie_secure_suffix, cookie_value};
use super::dashboard_api::{export_town_file, read_town_upload, write_town_file};
use super::dashboard_ui::Ui;
use crate::app::AppState;
use crate::db::UserRecord;

const USER_TOKEN_MAX_AGE: u64 = 48 * 3600;

fn render<T: Template>(template: T) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            tracing::error!(%err, "render userdash šablony selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "userdash/userdash.html")]
struct UserdashPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "userdash/login.html")]
struct LoginPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "userdash/signup.html")]
struct SignupPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "userdash/unauthed.html")]
struct UnauthedPage {
    ui: Ui,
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

fn user_from_cookie(state: &AppState, headers: &HeaderMap) -> Option<UserRecord> {
    let token = cookie_value(headers, "userToken")?;
    state.db.user_by_access_token(&token).ok().flatten()
}

async fn index(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    blocking(move || {
        if user_from_cookie(&state, &headers).is_some() {
            render(UserdashPage { ui })
        } else {
            render(UnauthedPage { ui })
        }
    })
    .await
}

async fn login_page(headers: HeaderMap) -> Response {
    render(LoginPage {
        ui: Ui::from_headers(&headers),
    })
}

async fn signup_page(headers: HeaderMap) -> Response {
    render(SignupPage {
        ui: Ui::from_headers(&headers),
    })
}

async fn signup(State(state): State<AppState>, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    blocking(move || {
        if matches!(state.db.user_by_email(&email), Ok(Some(_))) {
            return (StatusCode::BAD_REQUEST, "Email already in use").into_response();
        }
        let (user_id, mayhem_id) = match state
            .db
            .next_user_ids(state.config.starting_uid, &state.config.starting_mid)
        {
            Ok(ids) => ids,
            Err(err) => {
                tracing::error!(%err, "signup: přidělení ID selhalo");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        let local = email.split('@').next().unwrap_or("player").to_lowercase();
        let suffix: u16 = rand::rng().random();
        let user = UserRecord {
            mayhem_id: Some(mayhem_id),
            user_id: Some(user_id),
            user_name: Some(format!("{local}_{suffix:04x}")),
            user_email: Some(email),
            user_access_token: Some(super::connect::generate_token("AT", user_id)),
            user_access_code: Some(super::connect::generate_token("AC", user_id)),
            ..Default::default()
        };
        match state.db.insert_user(&user) {
            Ok(()) => {
                // Uvítací donuty (config welcome_donuts, výchozí
                // vypnuto) – jen jednou, best-effort.
                crate::rewards::grant_welcome_donuts(&state, &user);
                (StatusCode::OK, "User created successfully").into_response()
            }
            Err(err) => {
                let message = err.to_string();
                if message.contains("UNIQUE constraint failed") {
                    (StatusCode::BAD_REQUEST, "Email already in use").into_response()
                } else {
                    tracing::error!(%err, "signup: vložení uživatele selhalo");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            }
        }
    })
    .await
}

async fn login(State(state): State<AppState>, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    let code = body.get("code").and_then(|v| match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    let Some(code) = code else {
        return (StatusCode::BAD_REQUEST, "Missing field: code").into_response();
    };
    let check_code = state.config.use_smtp || state.config.use_tsto_api;
    blocking(move || {
        let user = match state.db.user_by_email(&email) {
            Ok(Some(user)) => user,
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({"message": "No users found with that email"})),
                )
                    .into_response();
            }
        };
        if check_code {
            let expected = user.user_cred.map(|c| c.to_string());
            if expected.as_deref() != Some(code.trim()) {
                return (StatusCode::BAD_REQUEST, "Invalid code").into_response();
            }
        }
        // Denní odměna za první přihlášení v daný den UTC
        // (config daily_reward_donuts, výchozí vypnuto).
        crate::rewards::grant_daily_reward(&state, &user);
        let token = user.user_access_token.clone().unwrap_or_default();
        (
            StatusCode::OK,
            [(
                header::SET_COOKIE,
                format!(
                    "userToken={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={USER_TOKEN_MAX_AGE}{}",
                    cookie_secure_suffix(&state)
                ),
            )],
            "Logged you in",
        )
            .into_response()
    })
    .await
}

async fn logout(State(state): State<AppState>) -> Response {
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "userToken=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                cookie_secure_suffix(&state)
            ),
        )],
        "Logged you out",
    )
        .into_response()
}

async fn send_code(State(state): State<AppState>, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    let exists = {
        let db = state.db.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(move || matches!(db.user_by_email(&email), Ok(Some(_))))
            .await
            .unwrap_or(false)
    };
    if !exists {
        return (
            StatusCode::BAD_REQUEST,
            "Could not find a user with the email",
        )
            .into_response();
    }
    // Přísný limit odesílání kódů na e-mail (IP limit řeší
    // middleware); chrání před spamem kódů na cizí adresu.
    if let Some(retry_after) = crate::rate_limit::check_code_email_limit(&state, &email) {
        tracing::warn!("rate limit ověřovacích kódů pro e-mail překročen (userdash sendCode)");
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(
                header::RETRY_AFTER,
                retry_after.as_secs().max(1).to_string(),
            )],
            "Too many requests",
        )
            .into_response();
    }
    if state.config.use_tsto_api {
        super::identity::send_code_via_tsto(&state, &email).await;
    } else if state.config.use_smtp {
        super::identity::send_code_via_smtp(&state, &email).await;
    }
    // Překlep originálu zachován kvůli kompatibilitě.
    (StatusCode::OK, "Sendt code").into_response()
}

async fn get_account_info(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || match user_from_cookie(&state, &headers) {
        Some(user) => {
            let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
            axum::Json(json!({
                "username": user.user_name,
                "email": user.user_email,
                "mayhemId": user.mayhem_id,
                "avatarsEnabled": state.config.avatars_enabled,
                "hasAvatar": state.config.avatars_enabled
                    && crate::avatar::has_avatar(&state.config.data_directory, &mayhem_id),
                "avatarUrl": if state.config.avatars_enabled {
                    Some(format!("/avatar/{mayhem_id}"))
                } else {
                    None
                },
            }))
            .into_response()
        }
        None => (StatusCode::BAD_REQUEST, "No user found with that token").into_response(),
    })
    .await
}

/// POST /userdash/api/uploadAvatar (multipart pole `avatar`) –
/// nahraje vlastní avatar hráče. Jen PNG/JPEG/WebP podle
/// magic bytes, max. 1 MiB; ukládá se do
/// `data/<mayhemId>/avatar.<ext>` (zálohy ho vezmou samy).
async fn upload_avatar(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    if !state.config.avatars_enabled {
        return (StatusCode::FORBIDDEN, "Avatars are disabled").into_response();
    }
    let mut avatar_bytes: Option<Bytes> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(%err, "multipart upload avataru selhal");
                return (StatusCode::BAD_REQUEST, "Upload failed").into_response();
            }
        };
        let name = field.name().unwrap_or_default().to_owned();
        match field.bytes().await {
            Ok(bytes) => {
                if name == "avatar" {
                    if bytes.len() > crate::avatar::MAX_AVATAR_BYTES {
                        return (StatusCode::PAYLOAD_TOO_LARGE, "Avatar file is too large")
                            .into_response();
                    }
                    avatar_bytes = Some(bytes);
                }
            }
            Err(err) => {
                tracing::warn!(%err, "čtení multipart pole avataru selhalo");
                return (StatusCode::BAD_REQUEST, "Upload failed").into_response();
            }
        }
    }
    let Some(bytes) = avatar_bytes else {
        return (StatusCode::BAD_REQUEST, "No avatar uploaded").into_response();
    };
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        match crate::avatar::store_avatar(&state.config.data_directory, &mayhem_id, &bytes) {
            Ok(_kind) => (StatusCode::OK, "Avatar uploaded").into_response(),
            Err(crate::avatar::AvatarError::TooLarge) => {
                (StatusCode::PAYLOAD_TOO_LARGE, "Avatar file is too large").into_response()
            }
            Err(
                crate::avatar::AvatarError::UnsupportedFormat | crate::avatar::AvatarError::Empty,
            ) => (
                StatusCode::BAD_REQUEST,
                "Unsupported avatar format (PNG, JPEG or WebP only)",
            )
                .into_response(),
            Err(err) => {
                tracing::error!(%err, "uložení avataru selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /userdash/api/deleteAvatar – smaže vlastní avatar,
/// hráč pak zase dostává výchozí obrázek s iniciálou.
async fn delete_avatar(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.config.avatars_enabled {
        return (StatusCode::FORBIDDEN, "Avatars are disabled").into_response();
    }
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        crate::avatar::delete_avatar(&state.config.data_directory, &mayhem_id);
        (StatusCode::OK, "Avatar deleted").into_response()
    })
    .await
}

async fn change_username(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let Some(username) = str_field(&body, "username") else {
        return (StatusCode::BAD_REQUEST, "Missing field: username").into_response();
    };
    blocking(move || {
        let Some(token) = cookie_value(&headers, "userToken") else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        if user_from_cookie(&state, &headers).is_none() {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        }
        match state.db.update_username_by_token(&token, &username) {
            Ok(_) => (StatusCode::OK, "Updated username").into_response(),
            Err(err) => {
                if err.to_string().contains("UNIQUE constraint failed") {
                    (StatusCode::BAD_REQUEST, "Username already in use").into_response()
                } else {
                    tracing::error!(%err, "changeUsername selhal");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            }
        }
    })
    .await
}

async fn change_email(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    blocking(move || {
        let Some(token) = cookie_value(&headers, "userToken") else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        if user_from_cookie(&state, &headers).is_none() {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        }
        match state.db.update_email_by_token(&token, &email) {
            Ok(_) => (StatusCode::OK, "Updated email").into_response(),
            Err(err) => {
                if err.to_string().contains("UNIQUE constraint failed") {
                    (StatusCode::BAD_REQUEST, "Email already in use").into_response()
                } else {
                    tracing::error!(%err, "changeEmail selhal");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            }
        }
    })
    .await
}

async fn delete_account(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let wipe_email = user_from_cookie(&state, &headers)
        .and_then(|u| u.user_email)
        .filter(|e| !e.trim().is_empty());
    let wipe_state = state.clone();
    let response = blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        if let Err(err) = state.db.delete_user_by_mayhem_id(&mayhem_id) {
            tracing::error!(%err, "deleteAccount selhal");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        let safe = !mayhem_id.is_empty()
            && mayhem_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if safe {
            let dir = state.config.data_directory.join(&mayhem_id);
            if dir.exists()
                && let Err(err) = std::fs::remove_dir_all(&dir)
            {
                tracing::warn!(%err, ?dir, "smazání dat účtu selhalo");
            }
        }
        state.town_cache.invalidate(&mayhem_id);
        (
            StatusCode::OK,
            [(
                header::SET_COOKIE,
                format!(
                    "userToken=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                    cookie_secure_suffix(&state)
                ),
            )],
            "Deleted user",
        )
            .into_response()
    })
    .await;
    if response.status() == StatusCode::OK
        && let Some(email) = wipe_email
    {
        tokio::spawn(async move {
            crate::tsto::wipe_notice(&wipe_state, &email, "player").await;
        });
    }
    response
}

async fn upload_town(
    State(state): State<AppState>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let (_fields, town) = match read_town_upload(multipart).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    let Some(bytes) = town else {
        return (StatusCode::BAD_REQUEST, "No town uploaded").into_response();
    };
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        let path = match user.land_save_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => std::path::PathBuf::from(path),
            None => {
                let path = state
                    .config
                    .data_directory
                    .join(&mayhem_id)
                    .join(format!("{mayhem_id}.land"));
                let _ = state
                    .db
                    .update_land_save_path(&mayhem_id, &path.to_string_lossy());
                path
            }
        };
        match write_town_file(&path, &bytes, Some((&state.town_cache, &mayhem_id))) {
            Ok(_backup) => (StatusCode::OK, "Town uploaded").into_response(),
            Err(response) => response,
        }
    })
    .await
}

async fn export_town(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        match user.land_save_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => export_town_file(&state, &mayhem_id, std::path::Path::new(path)),
            None => (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response(),
        }
    })
    .await
}

/// Max. hráčů v žebříčku.
const LEADERBOARD_LIMIT: usize = 50;

/// Úroveň hráče z land dat: `userData.level`, jinak
/// `friendData.level`. Když land chybí/nejde dekódovat/úroveň
/// v něm není, vrací zástupnou úroveň 1 (nové město) – viz
/// README. Land se jen čte, nikdy nemění.
fn land_level(state: &AppState, mayhem_id: &str, land_save_path: Option<&str>) -> i64 {
    use prost::Message;
    let path = match land_save_path.filter(|p| !p.is_empty()) {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            let safe = mayhem_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !safe {
                return 1;
            }
            state
                .config
                .data_directory
                .join(mayhem_id)
                .join(format!("{mayhem_id}.land"))
        }
    };
    let Ok(bytes) = state.town_cache.read(mayhem_id, &path) else {
        return 1;
    };
    let Ok(land) = crate::proto::data::LandMessage::decode(&bytes[..]) else {
        return 1;
    };
    if let Some(level) = land.user_data.and_then(|u| u.level).filter(|l| *l > 0) {
        return i64::from(level);
    }
    if let Some(level) = land.friend_data.and_then(|f| f.level).filter(|l| *l > 0) {
        return i64::from(level);
    }
    1
}

/// GET /userdash/api/leaderboard – žebříček hráčů pro user
/// dashboard: jen jméno + úroveň (žádné e-maily ani MayhemId),
/// seřazeno podle úrovně sestupně, pak podle jména. Jen pro
/// přihlášené; při `leaderboard_enabled = false` vrací
/// `enabled: false` a prázdný seznam (žádná data).
async fn leaderboard(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        if user_from_cookie(&state, &headers).is_none() {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        }
        if !state.config.leaderboard_enabled {
            return axum::Json(json!({"enabled": false, "players": []})).into_response();
        }
        let players = match state.db.leaderboard_players() {
            Ok(players) => players,
            Err(err) => {
                tracing::error!(%err, "žebříček: dotaz na hráče selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        let mut entries: Vec<(String, i64)> = players
            .iter()
            .map(|(name, mayhem_id, land_path)| {
                (
                    name.clone(),
                    land_level(&state, mayhem_id, land_path.as_deref()),
                )
            })
            .collect();
        entries.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
        });
        entries.truncate(LEADERBOARD_LIMIT);
        let avatars_enabled = state.config.avatars_enabled;
        let players: Vec<Value> = entries
            .into_iter()
            .enumerate()
            .map(|(index, (username, level))| {
                // Avatar přes jméno, ne MayhemId – žebříček
                // MayhemId záměrně neposílá (viz výše).
                let avatar_url = avatars_enabled
                    .then(|| format!("/avatar/u/{}", percent_encode_path(&username)));
                json!({
                    "rank": index + 1,
                    "username": username,
                    "level": level,
                    "avatarUrl": avatar_url,
                })
            })
            .collect();
        axum::Json(json!({"enabled": true, "players": players})).into_response()
    })
    .await
}

/// Percent-encoding jednoho segmentu cesty (jméno hráče
/// v URL avataru žebříčku).
fn percent_encode_path(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn router() -> Router<AppState> {
    let account_api = Router::new()
        .route("/signup", post(signup))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/sendCode", post(send_code))
        .route("/getAccountInfo", get(get_account_info))
        .route("/leaderboard", get(leaderboard))
        .route("/changeUsername", post(change_username))
        .route("/changeEmail", post(change_email))
        .route("/deleteAccount", post(delete_account))
        .route("/uploadTown", post(upload_town))
        .route("/exportTown", get(export_town))
        .route("/deleteAvatar", post(delete_avatar))
        .layer(axum::extract::DefaultBodyLimit::max(52_428_800));
    // Upload avataru má vlastní, mnohem menší limit těla
    // (1 MiB obrázek + multipart režie).
    let avatar_api = Router::new()
        .route("/uploadAvatar", post(upload_avatar))
        .layer(axum::extract::DefaultBodyLimit::max(
            crate::avatar::MAX_AVATAR_BYTES + 65_536,
        ));
    let account_api = account_api.merge(avatar_api);
    Router::new()
        .route("/", get(index))
        .route("/login", get(login_page))
        .route("/signup", get(signup_page))
        .nest("/api", super::dashboard_api::router().merge(account_api))
}
