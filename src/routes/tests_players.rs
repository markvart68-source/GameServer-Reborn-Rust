//! Integrační testy dávky 5 (hráči): uvítací donuty, denní
//! odměna a žebříček v user dashboardu.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::{Database, UserRecord};
use crate::proto::data;
use crate::session::SessionManager;

struct Fixture {
    app: AppService,
    state: AppState,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn fixture(welcome_donuts: i64, daily_reward_donuts: i64, leaderboard_enabled: bool) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-players-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        starting_donuts: 25,
        starting_uid: 1000,
        starting_mid: "2000".to_owned(),
        welcome_donuts,
        daily_reward_donuts,
        leaderboard_enabled,
        ..Config::default()
    };
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    let app = service(state.clone());
    Fixture { app, state, dir }
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>, Option<String>) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(body.into()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or_default().to_owned());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec(), cookie)
}

async fn call_json(
    app: &AppService,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (StatusCode, Vec<u8>, Option<String>) {
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    call(app, "POST", uri, &all, serde_json::to_vec(&body).unwrap()).await
}

/// Zůstatek donutů hráče podle e-mailu (přes currency_store).
fn balance_by_email(fx: &Fixture, email: &str) -> i64 {
    let user = fx.state.db.user_by_email(email).unwrap().unwrap();
    balance_of(fx, &user)
}

fn balance_of(fx: &Fixture, user: &UserRecord) -> i64 {
    let mayhem_id = user.mayhem_id.as_deref().unwrap();
    let path = match user.currency_save_path.as_deref().filter(|p| !p.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => fx
            .state
            .config
            .data_directory
            .join(mayhem_id)
            .join(format!("{mayhem_id}.currency")),
    };
    crate::currency_store::peek_balance(&path, fx.state.config.starting_donuts)
}

#[tokio::test]
async fn welcome_and_daily_via_userdash_once_per_day() {
    let fx = fixture(100, 10, true);

    // Signup: starting 25 + uvítacích 100, denní zatím ne.
    let (status, _, _) = call_json(
        &fx.app,
        "/userdash/api/signup",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(balance_by_email(&fx, "lisa@example.test"), 125);

    // Opakované volání uvítacího grantu nezdvojí.
    let user = fx
        .state
        .db
        .user_by_email("lisa@example.test")
        .unwrap()
        .unwrap();
    crate::rewards::grant_welcome_donuts(&fx.state, &user);
    assert_eq!(balance_by_email(&fx, "lisa@example.test"), 125);

    // První přihlášení dne: +10. Druhé tentýž den: nic.
    for expected in [135, 135] {
        let (status, _, cookie) = call_json(
            &fx.app,
            "/userdash/api/login",
            &[],
            json!({"email": "lisa@example.test", "code": "12345"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(cookie.unwrap().starts_with("userToken="));
        assert_eq!(balance_by_email(&fx, "lisa@example.test"), expected);
    }
    let mayhem_id = user.mayhem_id.clone().unwrap();
    let today = crate::rewards::utc_day(crate::routes::common::now_secs());
    assert_eq!(
        fx.state.db.last_daily_reward_day(&mayhem_id).unwrap(),
        Some(today)
    );

    // Další den (explicitní čas): znovu +10, a tentýž den už ne.
    let tomorrow = crate::routes::common::now_secs() + 86_400;
    crate::rewards::grant_daily_reward_at(&fx.state, &user, tomorrow);
    crate::rewards::grant_daily_reward_at(&fx.state, &user, tomorrow + 3600);
    assert_eq!(balance_by_email(&fx, "lisa@example.test"), 145);
}

#[tokio::test]
async fn rewards_disabled_by_default_change_nothing() {
    let fx = fixture(0, 0, true);
    let (status, _, _) = call_json(
        &fx.app,
        "/userdash/api/signup",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call_json(
        &fx.app,
        "/userdash/api/login",
        &[],
        json!({"email": "lisa@example.test", "code": "12345"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Žádný měnový soubor nevznikl a evidence odměn je prázdná –
    // chování jako před dávkou 5.
    let user = fx
        .state
        .db
        .user_by_email("lisa@example.test")
        .unwrap()
        .unwrap();
    assert!(user.currency_save_path.is_none());
    let player_dir = fx
        .state
        .config
        .data_directory
        .join(user.mayhem_id.as_deref().unwrap());
    assert!(!player_dir.join("donuts.txt").exists());
    assert_eq!(
        fx.state
            .db
            .last_daily_reward_day(user.mayhem_id.as_deref().unwrap())
            .unwrap(),
        None
    );
    assert_eq!(balance_by_email(&fx, "lisa@example.test"), 25);
}

#[tokio::test]
async fn connect_new_account_welcome_and_daily_not_doubled() {
    let fx = fixture(100, 10, true);
    let sig = format!(
        "{}.podpis",
        URL_SAFE_NO_PAD.encode(r#"{"advertisingId":"device-1"}"#)
    );
    let auth_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_anonymous&sig={sig}"
    );

    // Nový účet: starting 25 + uvítacích 100 + denní 10
    // (první přihlášení do hry tentýž den).
    let (status, body, _) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let code = serde_json::from_slice::<Value>(&body).unwrap()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let mayhem_id = fx.state.db.all_mayhem_ids().unwrap()[0].clone();
    let user = fx.state.db.user_by_mayhem_id(&mayhem_id).unwrap().unwrap();
    assert_eq!(balance_of(&fx, &user), 135);

    // Opakované přihlášení stejného zařízení + výměna code
    // za token: ani uvítací, ani denní se nezdvojí.
    let (status, _, _) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(
        &fx.app,
        "POST",
        &format!("/connect/token?grant_type=authorization_code&code={code}"),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fx.state.db.user_count().unwrap(), 1);
    assert_eq!(balance_of(&fx, &user), 135);
}

fn insert_player(
    fx: &Fixture,
    mayhem_id: &str,
    user_id: i64,
    name: Option<&str>,
    land: Option<data::LandMessage>,
) {
    let land_save_path = land.map(|land| {
        let path = fx
            .state
            .config
            .data_directory
            .join(mayhem_id)
            .join(format!("{mayhem_id}.land"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, land.encode_to_vec()).unwrap();
        path.to_string_lossy().into_owned()
    });
    fx.state
        .db
        .insert_user(&UserRecord {
            mayhem_id: Some(mayhem_id.to_owned()),
            user_id: Some(user_id),
            user_name: name.map(str::to_owned),
            user_email: Some(format!("{mayhem_id}@example.test")),
            user_access_token: Some(format!("token-{mayhem_id}")),
            land_save_path,
            ..Default::default()
        })
        .unwrap();
}

#[tokio::test]
async fn leaderboard_levels_privacy_and_toggle() {
    let fx = fixture(0, 0, true);
    // Homer: úroveň z userData, Marge: z friendData,
    // Bart: bez landu = zástupná 1, bezejmenný se nezobrazí.
    insert_player(
        &fx,
        "111",
        1001,
        Some("Homer"),
        Some(data::LandMessage {
            user_data: Some(data::land_message::UserData {
                level: Some(42),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    insert_player(
        &fx,
        "222",
        1002,
        Some("Marge"),
        Some(data::LandMessage {
            friend_data: Some(data::land_message::FriendData {
                level: Some(7),
                ..Default::default()
            }),
            ..Default::default()
        }),
    );
    insert_player(&fx, "333", 1003, Some("Bart"), None);
    insert_player(&fx, "444", 1004, None, None);

    // Bez přihlášení žádná data.
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/userdash/api/leaderboard",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body, _) = call(
        &fx.app,
        "GET",
        "/userdash/api/leaderboard",
        &[("cookie", "userToken=token-111")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    // Žádné e-maily ani MayhemId.
    assert!(!text.contains("example.test"), "{text}");
    assert!(!text.contains("\"111\""), "{text}");
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["enabled"], true);
    let players = value["players"].as_array().unwrap();
    assert_eq!(players.len(), 3);
    // Avatar jde přes jméno (/avatar/u/...), MayhemId se
    // v žebříčku dál neposílá.
    assert_eq!(
        players[0],
        json!({"rank": 1, "username": "Homer", "level": 42, "avatarUrl": "/avatar/u/Homer"})
    );
    assert_eq!(
        players[1],
        json!({"rank": 2, "username": "Marge", "level": 7, "avatarUrl": "/avatar/u/Marge"})
    );
    assert_eq!(
        players[2],
        json!({"rank": 3, "username": "Bart", "level": 1, "avatarUrl": "/avatar/u/Bart"})
    );

    // Vypnutý žebříček: enabled false, žádná data.
    let fx = fixture(0, 0, false);
    insert_player(&fx, "111", 1001, Some("Homer"), None);
    let (status, body, _) = call(
        &fx.app,
        "GET",
        "/userdash/api/leaderboard",
        &[("cookie", "userToken=token-111")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value, json!({"enabled": false, "players": []}));
}
