//! Integrační testy dávky 3 (admin): hromadné akce, ban/
//! whitelist hráčů a přehled přihlášení.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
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

const ADMIN_KEY: &str = "test-admin-key";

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

fn fixture(whitelist_enabled: bool) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-admin-{}", uuid::Uuid::new_v4()));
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
        admin_key: ADMIN_KEY.to_owned(),
        whitelist_enabled,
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

/// Hráč s platným land souborem (pro reset timerů) a měnou
/// inicializovanou na starting_donuts.
fn seed_player(fx: &Fixture, mayhem_id: &str, user_id: i64, name: &str) {
    let player_dir = fx.state.config.data_directory.join(mayhem_id);
    std::fs::create_dir_all(&player_dir).unwrap();
    let land_path = player_dir.join(format!("{mayhem_id}.land"));
    let land = data::LandMessage {
        id: Some(mayhem_id.to_owned()),
        ..Default::default()
    };
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    let currency_path = player_dir.join(format!("{mayhem_id}.currency"));
    crate::currency_store::load(mayhem_id, &currency_path, 25).unwrap();
    fx.state
        .db
        .insert_user(&UserRecord {
            mayhem_id: Some(mayhem_id.to_owned()),
            user_id: Some(user_id),
            user_name: Some(name.to_owned()),
            user_email: Some(format!("{name}@example.test")),
            user_access_token: Some(format!("token-{mayhem_id}")),
            user_access_code: Some(format!("code-{mayhem_id}")),
            land_save_path: Some(land_path.to_string_lossy().into_owned()),
            currency_save_path: Some(currency_path.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
}

fn balance(fx: &Fixture, mayhem_id: &str) -> i64 {
    let path = fx
        .state
        .config
        .data_directory
        .join(mayhem_id)
        .join(format!("{mayhem_id}.currency"));
    crate::currency_store::peek_balance(&path, 25)
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>) {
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
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec())
}

async fn admin_json(app: &AppService, uri: &str, body: Value) -> (StatusCode, Value) {
    let (status, bytes) = call(
        app,
        "POST",
        uri,
        &[
            ("content-type", "application/json"),
            ("x-admin-key", ADMIN_KEY),
        ],
        serde_json::to_vec(&body).unwrap(),
    )
    .await;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes).into_owned()}));
    (status, value)
}

fn sig(payload: &str) -> String {
    format!("{}.podpis", URL_SAFE_NO_PAD.encode(payload))
}

#[tokio::test]
async fn bulk_donuts_and_reset_timers() {
    let fx = fixture(false);
    seed_player(&fx, "111", 1001, "Homer");
    seed_player(&fx, "222", 1002, "Marge");
    seed_player(&fx, "333", 1003, "Bart");

    // Bez admina odmítnuto.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/dashboard/api/bulk/donuts",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "action": "add", "amount": 1, "scope": "all", "confirm": true
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Validace: chybějící potvrzení, špatná akce/částka/scope/seznam.
    for body in [
        json!({"action": "add", "amount": 1, "scope": "all"}),
        json!({"action": "add", "amount": 1, "scope": "all", "confirm": false}),
        json!({"action": "multiply", "amount": 1, "scope": "all", "confirm": true}),
        json!({"action": "add", "amount": 0, "scope": "all", "confirm": true}),
        json!({"action": "add", "amount": -5, "scope": "all", "confirm": true}),
        json!({"action": "set", "amount": -1, "scope": "all", "confirm": true}),
        json!({"action": "add", "amount": 1, "scope": "some", "confirm": true}),
        json!({"action": "add", "amount": 1, "scope": "selected", "mayhemIds": [], "confirm": true}),
        json!({"action": "add", "amount": 1, "scope": "selected", "mayhemIds": ["../etc"], "confirm": true}),
    ] {
        let (status, _) = admin_json(&fx.app, "/dashboard/api/bulk/donuts", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(balance(&fx, "111"), 25, "validace nesmí nic změnit");

    // Přidat vybraným + neexistující hráč = částečná chyba.
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/bulk/donuts",
        json!({
            "action": "add", "amount": 100, "scope": "selected",
            "mayhemIds": ["111", "222", "999", "111"], "confirm": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["targeted"], 3);
    assert_eq!(body["affected"], 2);
    assert_eq!(body["failed"], 1);
    assert_eq!(body["errors"][0]["mayhemId"], "999");
    assert_eq!(balance(&fx, "111"), 125);
    assert_eq!(balance(&fx, "222"), 125);
    assert_eq!(balance(&fx, "333"), 25);
    // donuts.txt je zdroj pravdy.
    let txt = std::fs::read_to_string(
        fx.state
            .config
            .data_directory
            .join("111")
            .join("donuts.txt"),
    )
    .unwrap();
    assert!(txt.contains("balance=125"), "{txt}");

    // Odebrat všem (pod nulu se ořízne na 0), pak nastavit jednomu.
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/bulk/donuts",
        json!({"action": "remove", "amount": 200, "scope": "all", "confirm": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["affected"], 3);
    assert_eq!(balance(&fx, "111"), 0);
    assert_eq!(balance(&fx, "333"), 0);
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/bulk/donuts",
        json!({
            "action": "set", "amount": 50, "scope": "selected",
            "mayhemIds": ["333"], "confirm": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(balance(&fx, "333"), 50);

    // Reset timerů vybraným (s chybou) i všem.
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/bulk/reset-timers",
        json!({"scope": "selected", "mayhemIds": ["111", "999"], "confirm": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["affected"], 1);
    assert_eq!(body["failed"], 1);
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/bulk/reset-timers",
        json!({"scope": "all", "confirm": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["affected"], 3);
    assert_eq!(body["failed"], 0);

    // Audit log obsahuje obě hromadné akce.
    let actions: Vec<String> = fx
        .state
        .db
        .list_audit_log(50)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert!(actions.iter().any(|a| a == "bulk_donuts"), "{actions:?}");
    assert!(
        actions.iter().any(|a| a == "bulk_reset_timers"),
        "{actions:?}"
    );
}

#[tokio::test]
async fn ban_blocks_login_until_unban_and_logins_are_recorded() {
    let fx = fixture(false);
    let auth_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_anonymous&sig={}",
        sig(r#"{"advertisingId":"device-ban"}"#)
    );
    // Vytvoření hráče přes connect + výměna code za token.
    let (status, body) = call(
        &fx.app,
        "GET",
        &auth_uri,
        &[("x-forwarded-for", "203.0.113.7")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let created: Value = serde_json::from_slice(&body).unwrap();
    let code = created["code"].as_str().unwrap().to_owned();
    let token = created["lnglv_token"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &fx.app,
        "POST",
        &format!("/connect/token?grant_type=authorization_code&code={code}"),
        &[("x-forwarded-for", "203.0.113.7")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fx.state.sessions.active_player_count(), 1);
    let mayhem_id = fx.state.db.list_users(1, 10, "").unwrap()[0]
        .mayhem_id
        .clone()
        .unwrap();

    // Ban bez důvodu odmítnut, s důvodem ukončí session.
    let (status, _) = admin_json(
        &fx.app,
        "/dashboard/api/users/ban",
        json!({"mayhemId": mayhem_id, "banned": true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/users/ban",
        json!({"mayhemId": mayhem_id, "banned": true, "reason": "podvádění"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["banned"], true);
    assert_eq!(body["sessionEnded"], true);
    assert_eq!(fx.state.sessions.active_player_count(), 0);

    // Login odmítnut všemi connect cestami, s důvodem.
    let (status, body) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let denied: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        denied["message"].as_str().unwrap().contains("podvádění"),
        "{denied}"
    );
    let (status, _) = call(
        &fx.app,
        "POST",
        &format!("/connect/token?grant_type=authorization_code&code={code}"),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &fx.app,
        "GET",
        "/connect/tokeninfo",
        &[("access_token", &token)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Přehled přihlášení: jen pro admina, obsahuje ok i banned,
    // IP z x-forwarded-for, žádný token.
    let (status, _) = call(&fx.app, "GET", "/dashboard/api/logins", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("/dashboard/api/logins?mayhemId={mayhem_id}"),
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8_lossy(&body).into_owned();
    assert!(!text.contains(&token) && !text.contains(&code), "{text}");
    let logins: Value = serde_json::from_slice(&body).unwrap();
    let entries = logins["data"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["result"] == "ok" && e["ip"] == "203.0.113.7")
    );
    assert!(entries.iter().filter(|e| e["result"] == "banned").count() >= 3);

    // Users výpis ukazuje ban; whitelist příznak jde nastavit.
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/users/whitelist",
        json!({"mayhemId": mayhem_id, "whitelisted": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["whitelisted"], true);
    assert_eq!(body["whitelistEnabled"], false);
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/users/get",
        json!({"page": 1, "pageSize": 10, "query": ""}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["Banned"], true);
    assert_eq!(body["data"][0]["BanReason"], "podvádění");
    assert_eq!(body["data"][0]["Whitelisted"], true);

    // Odbanování -> login zase funguje.
    let (status, body) = admin_json(
        &fx.app,
        "/dashboard/api/users/ban",
        json!({"mayhemId": mayhem_id, "banned": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["banned"], false);
    let (status, _) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);

    // Audit: ban i odbanování.
    let actions: Vec<String> = fx
        .state
        .db
        .list_audit_log(50)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert!(actions.iter().any(|a| a == "user_ban"), "{actions:?}");
    assert!(actions.iter().any(|a| a == "user_unban"), "{actions:?}");
    assert!(
        actions.iter().any(|a| a == "user_whitelist_add"),
        "{actions:?}"
    );
}

#[tokio::test]
async fn whitelist_mode_only_allows_whitelisted_players() {
    let fx = fixture(true);
    seed_player(&fx, "111", 1001, "Homer");
    seed_player(&fx, "222", 1002, "Marge");
    fx.state
        .db
        .set_player_whitelisted("111", true, 1_700_000_000)
        .unwrap();

    // Na whitelistu: login OK. Mimo whitelist: 403.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/connect/token?grant_type=authorization_code&code=code-111",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &fx.app,
        "POST",
        "/connect/token?grant_type=authorization_code&code=code-222",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let denied: Value = serde_json::from_slice(&body).unwrap();
    assert!(
        denied["message"].as_str().unwrap().contains("whitelist"),
        "{denied}"
    );

    // Nový anonymní hráč se při zapnutém whitelistu nepřihlásí
    // (účet vznikne, admin ho může přidat na whitelist).
    let auth_uri = format!(
        "/connect/auth?response_type=code&authenticator_login_type=mobile_anonymous&sig={}",
        sig(r#"{"advertisingId":"device-new"}"#)
    );
    let (status, _) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Ban má přednost i před whitelistem.
    fx.state
        .db
        .set_player_banned("111", true, "test", "x-admin-key", 1_700_000_000)
        .unwrap();
    let (status, _) = call(
        &fx.app,
        "POST",
        "/connect/token?grant_type=authorization_code&code=code-111",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Odmítnutí jsou v přehledu přihlášení.
    let logins = fx.state.db.list_player_logins(20, None).unwrap();
    assert!(logins.iter().any(|l| l.result == "not_whitelisted"));
    assert!(logins.iter().any(|l| l.result == "banned"));
    assert!(logins.iter().any(|l| l.result == "ok"));
}
