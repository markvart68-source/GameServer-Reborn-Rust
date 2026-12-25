//! Integrační testy dashboardů Fáze 4 (moduly 21–23).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::{Database, UserRecord};
use crate::session::SessionManager;

const ADMIN_KEY: &str = "test-admin-key";
const ADMIN_EMAIL: &str = "admin@example.com";
const ADMIN_PASSWORD: &str = "spravne-heslo-123";

struct Fixture {
    app: AppService,
    state: AppState,
    dir: PathBuf,
    config_path: PathBuf,
    backup_dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn user(mayhem_id: &str, user_id: i64, name: &str, email: &str, token: &str) -> UserRecord {
    UserRecord {
        mayhem_id: Some(mayhem_id.to_owned()),
        user_id: Some(user_id),
        user_name: Some(name.to_owned()),
        user_email: Some(email.to_owned()),
        user_cred: Some(12_345),
        user_access_token: Some(token.to_owned()),
        ..Default::default()
    }
}

fn fixture() -> Fixture {
    fixture_with_https(false)
}

fn fixture_with_https(https_enabled: bool) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-dashboard-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    let backup_dir = dir.join("backups");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        starting_donuts: 25,
        admin_key: ADMIN_KEY.to_owned(),
        jwt_secret: "test-jwt-secret".to_owned(),
        tsto_api_key: "test-tsto-key".to_owned(),
        smtp_pass: "test-smtp-pass".to_owned(),
        backup_directory: backup_dir.clone(),
        https_enabled,
        ..Config::default()
    };
    let config_path = dir.join("config.toml");
    config.save(&config_path).unwrap();

    let db = Database::open_in_memory().unwrap();
    let mut homer = user("111", 1001, "Homer", "homer@example.test", "token-a");
    let land_path = data_dir.join("111").join("111.land");
    std::fs::create_dir_all(land_path.parent().unwrap()).unwrap();
    std::fs::write(&land_path, b"homer-town").unwrap();
    homer.land_save_path = Some(land_path.to_string_lossy().into_owned());
    db.insert_user(&homer).unwrap();
    db.insert_user(&user("222", 1002, "Marge", "marge@example.test", "token-b"))
        .unwrap();
    db.insert_user(&user("333", 1003, "Bart", "bart@example.test", "token-c"))
        .unwrap();

    let state = AppState::new(config, db, Arc::new(SessionManager::default()))
        .with_config_path(config_path.clone());
    state
        .sessions
        .track_session("1001", "111", "test-host", Some("Homer".to_owned()));
    let app = service(state.clone());
    Fixture {
        app,
        state,
        dir,
        config_path,
        backup_dir,
    }
}

struct TestResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl TestResponse {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("odpověď není JSON ({err}): {}", self.text()))
    }

    fn set_cookie(&self) -> String {
        self.headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    }

    fn cookie_pair(&self, name: &str) -> String {
        let set_cookie = self.set_cookie();
        let pair = set_cookie.split(';').next().unwrap_or_default();
        assert!(
            pair.starts_with(&format!("{name}=")),
            "chybí cookie {name}: {set_cookie}"
        );
        pair.to_owned()
    }
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> TestResponse {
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
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    TestResponse {
        status,
        headers,
        body,
    }
}

async fn call_json(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> TestResponse {
    let mut all_headers = vec![("content-type", "application/json")];
    all_headers.extend_from_slice(headers);
    call(
        app,
        method,
        uri,
        &all_headers,
        serde_json::to_vec(&body).unwrap(),
    )
    .await
}

/// Setup admin účtu (první spuštění) a session cookie z něj.
/// Při opakovaném volání nad stejnou fixturou se místo setupu
/// přihlásí e-mailem a heslem.
async fn admin_cookie(app: &AppService) -> String {
    let response = call_json(
        app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({
            "email": ADMIN_EMAIL,
            "password": ADMIN_PASSWORD,
            "password_confirm": ADMIN_PASSWORD
        }),
    )
    .await;
    let response = if response.status == StatusCode::CONFLICT {
        call_json(
            app,
            "POST",
            "/dashboard/login",
            &[],
            json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
        )
        .await
    } else {
        response
    };
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let set_cookie = response.set_cookie();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    // Bez HTTPS nesmí být Secure, jinak by cookie přes
    // lokální HTTP nefungovala (HTTPS varianta má vlastní test).
    assert!(!set_cookie.contains("Secure"), "{set_cookie}");
    assert!(!set_cookie.contains(ADMIN_KEY), "cookie nesmí nést klíč");
    assert!(
        !set_cookie.contains(ADMIN_PASSWORD),
        "cookie nesmí nést heslo"
    );
    response.cookie_pair("adminSession")
}

async fn user_cookie(app: &AppService, email: &str) -> String {
    let response = call_json(
        app,
        "POST",
        "/userdash/api/login",
        &[],
        json!({"email": email, "code": "12345"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.set_cookie().contains("HttpOnly"));
    response.cookie_pair("userToken")
}

/// Platné město pro import (protobuf LandMessage jako export
/// z originálu); import neplatné soubory odmítá.
fn valid_town(id: &str) -> Vec<u8> {
    use prost::Message;
    crate::proto::data::LandMessage {
        id: Some(id.to_owned()),
        ..Default::default()
    }
    .encode_to_vec()
}

fn multipart_body(fields: &[(&str, &str)], town: Option<&[u8]>) -> (String, Vec<u8>) {
    let boundary = "----gsr-dashboard-test-boundary";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    if let Some(town) = town {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"town\"; filename=\"town.land\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(town);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[tokio::test]
async fn admin_login_session_and_logout() {
    let fx = fixture();

    // Bez admin účtu dashboard nabídne setup, ne login.
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("Vytvořit admin účet"));
    assert!(!response.text().contains("<h1>General</h1>"));

    // Login před setupem nefunguje.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    // Setup: krátké heslo a neshodná hesla neprojdou.
    for body in [
        json!({"email": ADMIN_EMAIL, "password": "kratke", "password_confirm": "kratke"}),
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD, "password_confirm": "jine-heslo-123"}),
        json!({"email": "neplatny", "password": ADMIN_PASSWORD, "password_confirm": ADMIN_PASSWORD}),
    ] {
        let response = call_json(&fx.app, "POST", "/dashboard/setup", &[], body).await;
        assert_eq!(
            response.status,
            StatusCode::BAD_REQUEST,
            "{}",
            response.text()
        );
    }

    let cookie = admin_cookie(&fx.app).await;

    // Setup podruhé už nejde.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({
            "email": "jiny@example.com",
            "password": ADMIN_PASSWORD,
            "password_confirm": ADMIN_PASSWORD
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    // Bez přihlášení login stránka (e-mail + heslo), špatné heslo 401.
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    assert!(response.text().contains("Přihlásit se"));
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": "spatne-heslo-123"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    // Přihlášení admin klíčem v prohlížeči už nefunguje.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"key": ADMIN_KEY}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Výchozí jazyk dashboardu je čeština (cookie dash_lang).
    for (path, heading) in [
        ("/dashboard", "<h1>Přehled</h1>"),
        ("/dashboard/event", "<h1>Event</h1>"),
        ("/dashboard/users", "<h1>Uživatelé</h1>"),
        ("/dashboard/players", "<h1>Hráči</h1>"),
        ("/dashboard/savefiles", "<h1>Uložená města</h1>"),
        ("/dashboard/backups", "<h1>Zálohy</h1>"),
        ("/dashboard/config", "<h1>Konfigurace</h1>"),
        ("/dashboard/logs", "<h1>Logy</h1>"),
        ("/dashboard/console", "<h1>Konzole</h1>"),
        ("/dashboard/security", "<h1>Zabezpečení</h1>"),
    ] {
        let response = call(
            &fx.app,
            "GET",
            path,
            &[("cookie", cookie.as_str())],
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{path}");
        assert!(response.text().contains(heading), "{path}");
    }

    // Hlavička x-admin-key pro API klienty funguje dál,
    // původní cookie adminKey už ne.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let legacy = format!("adminKey={ADMIN_KEY}");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("cookie", legacy.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call(
        &fx.app,
        "POST",
        "/dashboard/logout",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Logged you out");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_api_general_event_players_and_backups() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/players/count",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["data"], 1);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/players/current",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["success"], true);
    assert_eq!(body["data"]["players"][0]["username"], "Homer");
    assert_eq!(body["data"]["statistics"]["totalActive"], 1);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["status"], "Online");
    assert_eq!(body["connectedUsers"], 1);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({"timestamp": 1_700_000_000}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["lobbyTime"], 1_700_000_000_000i64);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/event/get",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], 1_700_000_000_000i64);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({"timestamp": 0}),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], 0);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/general/stop",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Stopped Server");
    assert!(!fx.state.running.load(Ordering::Relaxed));

    // Dashboard zůstává dostupný, user dashboard při zastavení ne.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["status"], "Offline");
    let response = call(&fx.app, "GET", "/userdash", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/general/start",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.text(), "Started Server");
    assert!(fx.state.running.load(Ordering::Relaxed));

    std::fs::write(
        fx.backup_dir.join("backup-test.json"),
        serde_json::to_vec(&json!({
            "name": "backup-test",
            "created": "2026-12-23T00:00:00Z",
            "size": 2048,
            "reason": "manual",
            "files": 3,
            "timestamp": 1_700_000_000
        }))
        .unwrap(),
    )
    .unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/backups/list",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["backupCount"], 1);
    assert_eq!(body["backups"][0]["name"], "backup-test");

    // Fáze 5: create/delete/restore skutečně fungují.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/create",
        &auth,
        json!({"reason": "manual"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let created = response.json();
    assert_eq!(created["success"], true);
    let backup_name = created["backup"]["name"].as_str().unwrap().to_owned();
    assert!(fx.backup_dir.join(format!("{backup_name}.zip")).exists());

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/restore",
        &auth,
        json!({"backupName": backup_name}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["success"], true);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/delete",
        &auth,
        json!({"backupName": backup_name}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["success"], true);

    // Bez názvu a s traversal názvem musí API odmítnout.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/delete",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/restore",
        &auth,
        json!({"backupName": "../evil"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn admin_api_users_savefiles_config_and_logs() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/get",
        &auth,
        json!({"page": 1, "pageSize": 10, "query": "Hom"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["UserName"], "Homer");

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/update",
        &auth,
        json!({"mayhemId": "111", "field": "UserName", "newValue": "Homer2"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/update",
        &auth,
        json!({"mayhemId": "111", "field": "UserAccessToken", "newValue": "x"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/setDonuts",
        &auth,
        json!({"mayhemId": "111", "donuts": 777}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Donuts updated");
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/get",
        &auth,
        json!({"page": 1, "pageSize": 10, "query": "111"}),
    )
    .await;
    let body = response.json();
    assert_eq!(body["data"][0]["UserName"], "Homer2");
    assert_eq!(body["data"][0]["DonutCount"], 777);

    let marge_town = valid_town("222");
    let (content_type, multipart) = multipart_body(&[("mayhemId", "222")], Some(&marge_town));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.text(), "Town uploaded");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/export?mayhemId=222",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, marge_town);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["starting_donuts"], 25);
    for field in ["admin_key", "jwt_secret", "tsto_api_key", "smtp_pass"] {
        assert_eq!(body[field], "", "{field} musí být maskované");
    }

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/config/update",
        &auth,
        json!({
            "starting_donuts": 77,
            "admin_key": "",
            "unknown_field": "ignored"
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Updated config");
    let saved = std::fs::read_to_string(&fx.config_path).unwrap();
    assert!(saved.contains("starting_donuts = 77"), "{saved}");
    assert!(saved.contains(&format!("admin_key = \"{ADMIN_KEY}\"")));
    assert!(!saved.contains("unknown_field"));

    // Restart se v testu nikdy nevolá úspěšně, jen bez auth.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/config/restart",
        &[],
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/logs?lines=5",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.json()["data"].is_array());
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/logs/stream",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/delete?mayhemId=222",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Deleted town");

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/delete",
        &auth,
        json!({"mayhemId": "333"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Deleted user");
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/get",
        &auth,
        json!({"page": 1, "pageSize": 10, "query": "Bart"}),
    )
    .await;
    assert!(response.json()["data"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn user_dashboard_account_and_town_flow() {
    let fx = fixture();

    // User dashboard sdílí jazyk/vzhled s admin dashboardem:
    // výchozí čeština, angličtina přes cookie dash_lang.
    let response = call(&fx.app, "GET", "/userdash", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("Nejsi přihlášený."));
    assert!(
        response
            .text()
            .contains(r#"<html lang="cs" data-theme="auto">"#)
    );
    let response = call(&fx.app, "GET", "/userdash/login", &[], Body::empty()).await;
    assert!(response.text().contains("<h1>Přihlášení</h1>"));
    let response = call(&fx.app, "GET", "/userdash/signup", &[], Body::empty()).await;
    assert!(response.text().contains("<h1>Registrace</h1>"));
    let en = [("cookie", "dash_lang=en; dash_theme=light")];
    let response = call(&fx.app, "GET", "/userdash", &en, Body::empty()).await;
    assert!(response.text().contains("You are not logged in."));
    assert!(
        response
            .text()
            .contains(r#"<html lang="en" data-theme="light">"#)
    );
    let response = call(&fx.app, "GET", "/userdash/login", &en, Body::empty()).await;
    assert!(response.text().contains("<h1>Login</h1>"));

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "User created successfully");
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.text(), "Email already in use");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/sendCode",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Sendt code");

    let cookie = user_cookie(&fx.app, "lisa@example.test").await;
    let auth = [("cookie", cookie.as_str())];
    let response = call(&fx.app, "GET", "/userdash", &auth, Body::empty()).await;
    assert!(response.text().contains("Uživatelský dashboard"));
    assert!(response.text().contains("Nebezpečná zóna"));
    assert!(!response.text().contains("Nejsi přihlášený."));

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["email"], "lisa@example.test");
    assert!(body["username"].as_str().unwrap().starts_with("lisa_"));

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/changeUsername",
        &auth,
        json!({"username": "LisaSimpson"}),
    )
    .await;
    assert_eq!(response.text(), "Updated username");
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/changeEmail",
        &auth,
        json!({"email": "lisa2@example.test"}),
    )
    .await;
    assert_eq!(response.text(), "Updated email");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["username"], "LisaSimpson");
    assert_eq!(body["email"], "lisa2@example.test");

    let lisa_town = valid_town("lisa");
    let (content_type, multipart) = multipart_body(&[], Some(&lisa_town));
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadTown",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.text(), "Town uploaded");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/exportTown",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, lisa_town);

    let response = call_json(&fx.app, "POST", "/userdash/api/logout", &auth, json!({})).await;
    assert_eq!(response.text(), "Logged you out");
    assert!(response.set_cookie().contains("Max-Age=0"));

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/deleteAccount",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Deleted user");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn user_dashboard_friends_flow() {
    let fx = fixture();
    let homer = user_cookie(&fx.app, "homer@example.test").await;
    let marge = user_cookie(&fx.app, "marge@example.test").await;
    let homer_auth = [("cookie", homer.as_str())];
    let marge_auth = [("cookie", marge.as_str())];

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/list",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/search",
        &homer_auth,
        json!({"username": "Mar"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["found"], true);
    assert_eq!(body["user"]["mayhemId"], "222");
    assert_eq!(body["relationshipStatus"], "none");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/send-request",
        &homer_auth,
        json!({"targetMayhemId": "222"}),
    )
    .await;
    assert_eq!(response.json()["success"], true);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/send-request",
        &homer_auth,
        json!({"targetMayhemId": "222"}),
    )
    .await;
    assert_eq!(response.json()["success"], false);
    assert_eq!(response.json()["message"], "Already pending");

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/pending-sent",
        &homer_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["pending"][0]["username"], "Marge");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/pending-received",
        &marge_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["pending"][0]["username"], "Homer");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/accept-request",
        &marge_auth,
        json!({"fromMayhemId": "111"}),
    )
    .await;
    assert_eq!(response.json()["success"], true);
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/list",
        &homer_auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["friends"][0]["username"], "Marge");
    assert_eq!(body["friends"][0]["isOnline"], false);

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/remove",
        &homer_auth,
        json!({"friendMayhemId": "222"}),
    )
    .await;
    assert_eq!(response.json()["success"], true);
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/list",
        &homer_auth,
        Body::empty(),
    )
    .await;
    assert!(response.json()["friends"].as_array().unwrap().is_empty());

    // Debug seznam uživatelů už není dostupný s pouhým user tokenem.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/debug/all-users",
        &homer_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/friends/debug/all-users",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["users"].as_array().unwrap().len(), 3);
}

fn current_totp_code(secret_base32: &str) -> String {
    let secret = totp_rs::Secret::try_from_base32(secret_base32).unwrap();
    let totp = totp_rs::Builder::new()
        .with_algorithm(totp_rs::Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .with_account_name(ADMIN_EMAIL)
        .with_issuer(Some("Project Eden"))
        .build()
        .unwrap();
    totp.generate_current().to_string()
}

#[tokio::test]
async fn admin_two_factor_and_recovery_codes() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    // Stav zabezpečení před zapnutím 2FA.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["email"], ADMIN_EMAIL);
    assert_eq!(response.json()["totp_enabled"], false);

    // Bez přihlášení nastavení zabezpečení nejde.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Zapnutí 2FA: secret + URI + QR, potvrzení špatným kódem neprojde.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/enable",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let secret = response.json()["secret"].as_str().unwrap().to_owned();
    assert!(
        response.json()["otpauth_uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/")
    );
    assert!(response.json()["qr_svg"].as_str().unwrap().contains("<svg"));

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/confirm",
        &auth,
        json!({"code": "000000"}),
    )
    .await;
    // 000000 by výjimečně mohl být platný kód; pak test pokračuje jinak.
    let recovery_codes: Vec<String> = if response.status == StatusCode::UNAUTHORIZED {
        let code = current_totp_code(&secret);
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/security/totp/confirm",
            &auth,
            json!({"code": code}),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        response.json()["recovery_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    } else {
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        response.json()["recovery_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(recovery_codes.len(), 8);

    // Přihlášení teď vyžaduje druhý krok.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["totp_required"], true);
    let pending = response.cookie_pair("adminPending2fa");

    // Špatný kód neprojde, správný ano.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": "spatny-kod"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let code = current_totp_code(&secret);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": code}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let session = response.cookie_pair("adminSession");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("cookie", session.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Záložní kód funguje jednou, podruhé už ne.
    for (index, expected) in [(0, StatusCode::OK), (0, StatusCode::UNAUTHORIZED)] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/login",
            &[],
            json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
        )
        .await;
        let pending = response.cookie_pair("adminPending2fa");
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/login/totp",
            &[("cookie", pending.as_str())],
            json!({"code": recovery_codes[index]}),
        )
        .await;
        assert_eq!(response.status, expected, "{}", response.text());
    }

    // Vypnutí 2FA vyžaduje heslo i kód; pak stačí zase heslo.
    let auth = [("cookie", session.as_str())];
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/disable",
        &auth,
        json!({"current_password": "spatne-heslo-123", "code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/disable",
        &auth,
        json!({"current_password": ADMIN_PASSWORD, "code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.json()["totp_required"], false);
}

#[tokio::test]
async fn admin_password_change_and_login_rate_limit() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    // Změna hesla: špatné současné neprojde, správné ano.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &auth,
        json!({"current_password": "spatne-heslo-123", "new_password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &auth,
        json!({"current_password": ADMIN_PASSWORD, "new_password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());

    // Staré heslo už nefunguje, nové ano.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Rate limit: po 5 neúspěších je přihlášení zamčené (429),
    // a to i se správným heslem.
    for _ in 0..5 {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/login",
            &[],
            json!({"email": ADMIN_EMAIL, "password": "spatne-heslo-123"}),
        )
        .await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    }
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn general_page_shows_setup_checklist() {
    let fx = fixture();
    // Bez přihlášení checklist vidět není (setup/login stránka).
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(
        !response.text().contains("Průvodce prvním spuštěním"),
        "{}",
        response.text()
    );

    let cookie = admin_cookie(&fx.app).await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.text();
    assert!(body.contains("Průvodce prvním spuštěním"), "{body}");
    // Admin účet po setupu splněný, SMTP/TSTO ve fixtuře ne.
    assert!(
        body.contains("✓ <strong>Admin účet vytvořen</strong>"),
        "{body}"
    );
    assert!(
        body.contains("✗ <strong>SMTP / TSTO API nastaveno</strong>"),
        "{body}"
    );
    assert!(body.contains("DLC složka existuje"), "{body}");
    assert!(body.contains("Zálohy zapnuté"), "{body}");
    assert!(body.contains("Autoupdate režim a kanál"), "{body}");
    assert!(body.contains("Režim: check, kanál: stable"), "{body}");
    // Žádná tajemství z konfigurace fixtury.
    assert!(!body.contains(ADMIN_KEY), "{body}");
    assert!(!body.contains("test-smtp-pass"), "{body}");
}

#[test]
fn setup_checklist_all_done_and_undone() {
    let dir = std::env::temp_dir().join(format!("gsr-checklist-{}", uuid::Uuid::new_v4()));
    let dlc_dir = dir.join("dlc");
    let backup_dir = dir.join("backups");
    std::fs::create_dir_all(dlc_dir.join("sub")).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();
    std::fs::write(dlc_dir.join("README.txt"), "readme").unwrap();
    std::fs::write(dlc_dir.join("sub").join("file.dlc"), "data").unwrap();
    // Metadata jedné proběhlé zálohy.
    std::fs::write(
        backup_dir.join("backup_test.json"),
        r#"{"name":"backup_test","timestamp":1700000000000}"#,
    )
    .unwrap();

    let config = Config {
        data_directory: dir.join("data"),
        dlc_directory: dlc_dir.clone(),
        backup_directory: backup_dir.clone(),
        use_smtp: true,
        smtp_host: "smtp.example.test".to_owned(),
        smtp_user: "server@example.test".to_owned(),
        smtp_pass: "heslo".to_owned(),
        ..Config::default()
    };
    let db = Database::open_in_memory().unwrap();
    db.create_admin_account(ADMIN_EMAIL, "hash", 0).unwrap();
    let state = AppState::new(config, db, Arc::new(SessionManager::default()));
    let items = super::dashboard::setup_checklist(&state);
    assert_eq!(items.len(), 5);
    assert!(
        items.iter().all(|item| item.done),
        "{:?}",
        items
            .iter()
            .map(|item| (item.label.as_str(), item.done, item.detail.as_str()))
            .collect::<Vec<_>>()
    );

    // Výchozí konfigurace bez admin účtu: nesplněné položky
    // (autoupdate check je splněný i ve výchozím stavu).
    let config = Config {
        data_directory: dir.join("data"),
        dlc_directory: dir.join("neexistuje"),
        backup_directory: dir.join("prazdne-zalohy"),
        ..Config::default()
    };
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    let items = super::dashboard::setup_checklist(&state);
    let done: Vec<bool> = items.iter().map(|item| item.done).collect();
    assert_eq!(done, vec![false, false, false, false, true]);
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn event_schedules_auto_on_off_and_manual_restore() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let now = crate::routes::common::now_secs();

    // Bez přihlášení plánování ani statistiky nejdou.
    for (method, uri) in [
        ("GET", "/dashboard/api/event/schedules"),
        ("GET", "/dashboard/api/stats?days=14"),
    ] {
        let response = call(&fx.app, method, uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }

    // Ruční event jako dosud.
    let manual = 1_700_000_000i64;
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({ "timestamp": manual }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], manual * 1000);
    assert_eq!(response.json()["overridden"], false);

    // Neplatné plány: konec před začátkem, už skončený, bez eventu.
    for body in [
        json!({ "timestamp": manual, "startsAt": now + 3600, "endsAt": now + 60 }),
        json!({ "timestamp": manual, "startsAt": now - 7200, "endsAt": now - 3600 }),
        json!({ "timestamp": 0, "startsAt": now - 60, "endsAt": now + 3600 }),
    ] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/event/schedules",
            &auth,
            body,
        )
        .await;
        assert_eq!(
            response.status,
            StatusCode::BAD_REQUEST,
            "{}",
            response.text()
        );
        assert!(response.json()["error"].is_string());
    }

    // Plán v právě běžícím okně se zapne hned a přebije ruční čas.
    let scheduled = 1_600_000_000i64;
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules",
        &auth,
        json!({
            "name": "Testovací event",
            "timestamp": scheduled,
            "startsAt": now - 60,
            "endsAt": now + 3600
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let schedule_id = response.json()["schedule"]["id"].as_i64().unwrap();
    assert_eq!(response.json()["schedule"]["state"], "active");
    assert_eq!(response.json()["activeScheduleId"], schedule_id);
    assert_eq!(
        fx.state.lobby_time.load(Ordering::Relaxed),
        scheduled * 1000
    );
    // Hra vidí naplánovaný čas.
    let response = call(&fx.app, "GET", "/mh/games/lobby/time", &[], Body::empty()).await;
    assert!(
        response.text().contains(&format!(
            "<epochMilliseconds>{}</epochMilliseconds>",
            scheduled * 1000
        )),
        "{}",
        response.text()
    );

    // Ruční nastavení během plánu se uloží, ale plán má přednost.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({ "timestamp": manual }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], scheduled * 1000);
    assert_eq!(response.json()["manualLobbyTime"], manual * 1000);
    assert_eq!(response.json()["overridden"], true);

    // Vypnutí plánu obnoví ruční čas; zapnutí ho zase přebije.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/toggle",
        &auth,
        json!({ "id": schedule_id, "enabled": false }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], manual * 1000);
    assert_eq!(response.json()["overridden"], false);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/toggle",
        &auth,
        json!({ "id": schedule_id, "enabled": true }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], scheduled * 1000);

    // Po skončení okna plánovač (reconcile) obnoví ruční čas.
    crate::event_schedule::reconcile(&fx.state, now + 3601);
    assert_eq!(fx.state.lobby_time.load(Ordering::Relaxed), manual * 1000);
    assert_eq!(fx.state.active_schedule_id.load(Ordering::Relaxed), 0);
    // V reálném čase okno ještě běží, takže výpis plán zase
    // aktivuje (simulace výše jen ověřila vypnutí po konci).
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/event/schedules",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["schedules"][0]["state"], "active");
    assert_eq!(response.json()["lobbyTime"], scheduled * 1000);

    // Smazání aktivního plánu obnoví ruční čas; druhé je 404.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/delete",
        &auth,
        json!({ "id": schedule_id }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["lobbyTime"], manual * 1000);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/delete",
        &auth,
        json!({ "id": schedule_id }),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    // Audit log: vytvoření/přepnutí/smazání adminem i automatické
    // zapnutí a vypnutí systémem.
    let audit = fx.state.db.list_audit_log(100).unwrap();
    let actions: Vec<(&str, &str)> = audit
        .iter()
        .map(|e| (e.actor.as_str(), e.action.as_str()))
        .collect();
    for expected in [
        (ADMIN_EMAIL, "event_schedule_create"),
        (ADMIN_EMAIL, "event_schedule_toggle"),
        (ADMIN_EMAIL, "event_schedule_delete"),
        ("system", "event_schedule_started"),
        ("system", "event_schedule_ended"),
    ] {
        assert!(
            actions.contains(&expected),
            "{expected:?} chybí v {actions:?}"
        );
    }
}

#[tokio::test]
async fn dashboard_stats_api_and_page() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let now = crate::routes::common::now_secs();
    let today = now.div_euclid(86_400) * 86_400;
    // Fixture účty vznikly dnes (CreatedAt při insertu); jedno
    // posuneme o den zpět a jedno necháme bez data vzniku.
    fx.state
        .db
        .update_user_created_at("222", Some(today - 86_400 + 3600))
        .unwrap();
    fx.state.db.update_user_created_at("333", None).unwrap();
    for (mayhem_id, result, at) in [
        ("111", "ok", today + 100),
        ("111", "ok", today + 200),
        ("222", "ok", today + 300),
        ("333", "banned", today + 400),
    ] {
        fx.state
            .db
            .insert_player_login(mayhem_id, None, None, "", "connect_auth", result, at)
            .unwrap();
    }

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/stats?days=14",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let body = response.json();
    assert_eq!(body["days"], 14);
    assert_eq!(body["series"].as_array().unwrap().len(), 14);
    let last = &body["series"][13];
    assert_eq!(last["activePlayers"], 2);
    assert_eq!(last["newAccounts"], 1);
    assert_eq!(body["series"][12]["newAccounts"], 1);
    assert_eq!(body["distinctActivePlayers"], 2);
    assert_eq!(body["totalUsers"], 3);
    assert_eq!(body["unknownCreatedAccounts"], 1);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/stats?days=30",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["series"].as_array().unwrap().len(), 30);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/stats?days=7",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);

    // Stránka statistik s oběma SVG grafy, jen pro admina.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/stats?days=30",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let text = response.text();
    assert!(text.contains("<h1>Statistiky</h1>"), "{text}");
    assert_eq!(text.matches("<svg").count(), 2, "{text}");
    assert!(text.contains("Aktivní hráči za den"), "{text}");
    assert!(text.contains("Nové účty za den"), "{text}");
    assert!(text.contains("posledních 30 dní"), "{text}");
    let response = call(&fx.app, "GET", "/dashboard/stats", &[], Body::empty()).await;
    assert!(!response.text().contains("<h1>Statistiky</h1>"));
}

#[tokio::test]
async fn dashboard_language_and_theme_cookies() {
    let fx = fixture();

    // Bez cookies: čeština a automatický vzhled (podle systému),
    // přepínače jazyka i vzhledu jsou na login/setup stránce.
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    let body = response.text();
    assert!(
        body.contains(r#"<html lang="cs" data-theme="auto">"#),
        "{body}"
    );
    assert!(body.contains("Vytvořit admin účet"), "{body}");
    assert!(body.contains(r#"id="dash-lang""#), "{body}");
    assert!(body.contains(r#"id="dash-theme""#), "{body}");
    assert!(body.contains("Automaticky"), "{body}");

    // Angličtina + tmavý režim přes cookies.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", "dash_lang=en; dash_theme=dark")],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(
        body.contains(r#"<html lang="en" data-theme="dark">"#),
        "{body}"
    );
    assert!(body.contains("Create admin account"), "{body}");
    assert!(
        body.contains(r#"<option value="en" selected>English</option>"#),
        "{body}"
    );

    // Neplatné hodnoty cookies padají zpět na češtinu/auto.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", "dash_lang=de; dash_theme=blue")],
        Body::empty(),
    )
    .await;
    assert!(
        response
            .text()
            .contains(r#"<html lang="cs" data-theme="auto">"#),
        "{}",
        response.text()
    );

    // Přihlášený admin: menu a hlavní stránky česky výchozí,
    // anglicky s cookie; vzhled se promítá do data-theme.
    let cookie = admin_cookie(&fx.app).await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/savefiles",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(body.contains("<h1>Uložená města</h1>"), "{body}");
    assert!(body.contains("Import města z originálu"), "{body}");
    assert!(body.contains("Odhlásit se"), "{body}");

    let en_cookie = format!("{cookie}; dash_lang=en; dash_theme=light");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/savefiles",
        &[("cookie", en_cookie.as_str())],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(
        body.contains(r#"<html lang="en" data-theme="light">"#),
        "{body}"
    );
    assert!(body.contains("<h1>Savefiles</h1>"), "{body}");
    assert!(body.contains("Import a town from the original"), "{body}");
    assert!(body.contains("Logout"), "{body}");
    // Dynamická tlačítka v tabulce jdou přes JS objekt T.
    assert!(body.contains(r#"importTown: "Import town""#), "{body}");

    // Průvodce prvním spuštěním se překládá taky.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", en_cookie.as_str())],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(body.contains("First-run guide"), "{body}");
    assert!(body.contains("Admin account created"), "{body}");

    // CSS: proměnné + světlý režim + prefers-color-scheme pro auto.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/assets/dashboard.css",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let css = response.text();
    assert!(css.contains("--bg:"), "chybí CSS proměnné");
    assert!(css.contains(r#":root[data-theme="light"]"#), "{css}");
    assert!(
        css.contains("@media (prefers-color-scheme: light)"),
        "{css}"
    );
    assert!(css.contains(r#":root[data-theme="auto"]"#), "{css}");
}

#[tokio::test]
async fn town_import_validates_and_backs_up_original() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let land_path = fx.dir.join("data").join("111").join("111.land");
    assert_eq!(std::fs::read(&land_path).unwrap(), b"homer-town");

    // Neplatný soubor: 400 a původní město beze změny, bez zálohy.
    let (content_type, multipart) =
        multipart_body(&[("mayhemId", "111")], Some(b"tohle-neni-landmessage!!"));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );
    assert_eq!(response.text(), "Invalid town file");
    assert_eq!(std::fs::read(&land_path).unwrap(), b"homer-town");

    // Prázdný soubor se odmítne taky.
    let (content_type, multipart) = multipart_body(&[("mayhemId", "111")], Some(b""));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&land_path).unwrap(), b"homer-town");

    // Platný import: přepíše město a původní zálohuje vedle něj.
    let new_town = valid_town("111-imported");
    let (content_type, multipart) = multipart_body(&[("mayhemId", "111")], Some(&new_town));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.text(), "Town uploaded");
    assert_eq!(std::fs::read(&land_path).unwrap(), new_town);
    let backups: Vec<_> = std::fs::read_dir(land_path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().contains(".land.bak-"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(std::fs::read(&backups[0]).unwrap(), b"homer-town");

    // User dashboard import sdílí validaci: neplatný soubor
    // odmítne a město hráče nezmění.
    let user = user_cookie(&fx.app, "homer@example.test").await;
    let (content_type, multipart) = multipart_body(&[], Some(b"neplatne-mesto!!"));
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadTown",
        &[
            ("cookie", user.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );
    assert_eq!(std::fs::read(&land_path).unwrap(), new_town);
}

#[tokio::test]
async fn https_enabled_marks_dashboard_cookies_secure() {
    // Se zapnutým HTTPS dostanou admin i user cookies
    // příznak Secure; routy samotné se nemění.
    let fx = fixture_with_https(true);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({
            "email": ADMIN_EMAIL,
            "password": ADMIN_PASSWORD,
            "password_confirm": ADMIN_PASSWORD
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let set_cookie = response.set_cookie();
    assert!(set_cookie.contains("; Secure"), "{set_cookie}");
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[],
        json!({"email": "homer@example.test", "code": "12345"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(
        response.set_cookie().contains("; Secure"),
        "{}",
        response.set_cookie()
    );

    // Logout cookie se maže se stejným příznakem.
    let response = call(&fx.app, "POST", "/dashboard/logout", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(
        response.set_cookie().contains("; Secure"),
        "{}",
        response.set_cookie()
    );
}

/// Živá konzole: stránka jen pro přihlášené, SSE stream
/// doručí snapshot ring bufferu i nové řádky, bez auth 401.
#[tokio::test]
async fn live_console_page_and_sse_stream() {
    use futures_core::Stream;

    let fx = fixture();
    let marker = format!("console-marker-{}", uuid::Uuid::new_v4());
    fx.state.console.publish("info", format!("start {marker}"));

    // Bez přihlášení stránka nabídne setup/login, stream 401.
    let response = call(&fx.app, "GET", "/dashboard/console", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(
        !response.text().contains("console-view"),
        "{}",
        response.text()
    );
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/console/stream",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Po přihlášení stránka konzole s ovládáním (cs výchozí).
    let cookie = admin_cookie(&fx.app).await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/console",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let page = response.text();
    assert!(page.contains("<h1>Konzole</h1>"), "{page}");
    assert!(page.contains("console-view"), "{page}");
    assert!(page.contains("/dashboard/api/console/stream"), "{page}");
    assert!(page.contains("Vymazat zobrazení"), "{page}");
    // Barevné kategorie: legenda + filtr jen přátelé.
    assert!(page.contains("Jen přátelé"), "{page}");
    assert!(page.contains("zelená – běžné, lze ignorovat"), "{page}");
    assert!(page.contains("modrá – přátelé"), "{page}");
    assert!(page.contains("bílá – ostatní"), "{page}");

    // Anglická varianta přes cookie dash_lang.
    let en_cookie = format!("{cookie}; dash_lang=en");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/console",
        &[("cookie", en_cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert!(response.text().contains("<h1>Console</h1>"));

    // SSE: snapshot obsahuje marker, po připojení chodí živé řádky.
    let request = Request::builder()
        .method("GET")
        .uri("/dashboard/api/console/stream")
        .header("cookie", cookie.as_str())
        .body(Body::empty())
        .unwrap();
    let response = fx.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream")),
        "{:?}",
        response.headers()
    );
    let mut stream = std::pin::pin!(response.into_body().into_data_stream());
    let live_marker = format!("live-{marker}");
    let hub = Arc::clone(&fx.state.console);
    let publisher = tokio::spawn(async move {
        // Publikuj opakovaně, dokud test stream nezavře –
        // první živý řádek může přijít dřív, než se odběr
        // stihne zaregistrovat (snapshot marker ale chodí vždy).
        for _ in 0..50 {
            hub.publish("warn", format!("živě {live_marker}"));
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    });
    let mut received = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !(received.contains(&marker) && received.contains(&format!("live-{marker}"))) {
        let chunk = tokio::time::timeout_at(
            deadline,
            std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)),
        )
        .await
        .expect("SSE stream nedoručil řádky včas")
        .expect("SSE stream skončil předčasně")
        .expect("chyba čtení SSE streamu");
        received.push_str(&String::from_utf8_lossy(&chunk));
    }
    publisher.abort();
    assert!(received.contains("\"level\":\"info\""), "{received}");
    assert!(received.contains("\"level\":\"warn\""), "{received}");
    // SSE payload nese i barevnou kategorii řádku.
    assert!(received.contains("\"category\":\"info\""), "{received}");
    assert!(received.contains("\"category\":\"warn\""), "{received}");
}

fn multipart_avatar(bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = "----gsr-avatar-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"avatar.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[tokio::test]
async fn player_avatars_upload_serve_and_game_urls() {
    let fx = fixture();
    let cookie = user_cookie(&fx.app, "homer@example.test").await;
    let auth = [("cookie", cookie.as_str())];
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-png-body";

    // Bez vlastního avataru endpoint vrací výchozí SVG s iniciálou.
    let response = call(&fx.app, "GET", "/avatar/111", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/svg+xml")
    );
    assert!(response.text().contains(">H<"), "{}", response.text());

    // Neobrázek (i s příponou .png) neprojde – rozhodují magic bytes.
    let (content_type, body) = multipart_avatar(b"not an image");
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadAvatar",
        &[("cookie", cookie.as_str()), ("content-type", &content_type)],
        body,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );

    // Bez přihlášení upload nejde.
    let (content_type, body) = multipart_avatar(PNG);
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadAvatar",
        &[("content-type", &content_type)],
        body,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );

    // Platný PNG se uloží do data/<mayhemId>/avatar.png a servíruje.
    let (content_type, body) = multipart_avatar(PNG);
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadAvatar",
        &[("cookie", cookie.as_str()), ("content-type", &content_type)],
        body,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(fx.dir.join("data/111/avatar.png").is_file());

    for uri in ["/avatar/111", "/avatar/111.png", "/avatar/u/Homer"] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
        assert_eq!(
            response
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png"),
            "{uri}"
        );
        assert_eq!(response.body, PNG, "{uri}");
    }

    // Catch-all ve formátu herního klienta: ID se vytáhne z cesty.
    fx.state
        .db
        .insert_user(&user(
            "3042000000000001",
            1004,
            "Ned",
            "ned@example.test",
            "token-d",
        ))
        .unwrap();
    crate::avatar::store_avatar(&fx.dir.join("data"), "3042000000000001", PNG).unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/avatar/persona/3042000000000001/128x128.png?size=64",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, PNG);
    // Neznámé ID v catch-allu dostane výchozí obrázek, ne 404.
    let response = call(
        &fx.app,
        "GET",
        "/avatar/persona/9999999999999999/128.png",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("<svg"), "{}", response.text());

    // getAccountInfo hlásí avatar, žebříček posílá avatarUrl přes jméno.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    let info = response.json();
    assert_eq!(info["avatarsEnabled"], true);
    assert_eq!(info["hasAvatar"], true);
    assert_eq!(info["avatarUrl"], "/avatar/111");

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/leaderboard",
        &auth,
        Body::empty(),
    )
    .await;
    let board = response.json();
    let homer = board["players"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["username"] == "Homer")
        .unwrap();
    assert_eq!(homer["avatarUrl"], "/avatar/u/Homer");

    // Directions: avatars.url míří na tento server, ostatní
    // serverData jako dosud na kořen serveru.
    let response = call(
        &fx.app,
        "GET",
        "/director/api/android/getDirectionByPackage?packageId=com.ea.game.simpsons4_row",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let directions = response.json();
    let server_data = directions["serverData"].as_array().unwrap();
    let avatars = server_data
        .iter()
        .find(|item| item["key"] == "avatars.url")
        .unwrap();
    assert_eq!(avatars["value"], "http://127.0.0.1:4242/avatar");
    let mayhem = server_data
        .iter()
        .find(|item| item["key"] == "mayhem.url")
        .unwrap();
    assert_eq!(mayhem["value"], "http://127.0.0.1:4242");

    // ClientConfig: OriginAvatarsUrl přepsaná na tento server.
    let response = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoClientConfig/",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    use prost::Message;
    let client =
        crate::proto::data::ClientConfigResponse::decode(response.body.as_slice()).unwrap();
    let origin_avatars = client
        .items
        .iter()
        .find(|item| item.name.as_deref() == Some("OriginAvatarsUrl"))
        .unwrap();
    assert_eq!(
        origin_avatars.value.as_deref(),
        Some("http://127.0.0.1:4242/avatar")
    );

    // Smazání avataru: soubor pryč, endpoint zase výchozí SVG.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/deleteAvatar",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(!fx.dir.join("data/111/avatar.png").exists());
    let response = call(&fx.app, "GET", "/avatar/111", &[], Body::empty()).await;
    assert!(response.text().contains(">H<"), "{}", response.text());
}

#[tokio::test]
async fn avatars_disabled_keeps_origin_urls_and_404() {
    let dir = std::env::temp_dir().join(format!("gsr-avatar-off-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: dir.join("data"),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        avatars_enabled: false,
        ..Config::default()
    };
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    let app = service(state);

    let response = call(&app, "GET", "/avatar/111", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    let response = call(
        &app,
        "GET",
        "/director/api/android/getDirectionByPackage?packageId=com.ea.game.simpsons4_row",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let directions = response.json();
    let avatars = directions["serverData"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["key"] == "avatars.url")
        .unwrap();
    assert_eq!(avatars["value"], "https://m.avatar.dm.origin.com");

    let response = call(
        &app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoClientConfig/",
        &[],
        Body::empty(),
    )
    .await;
    use prost::Message;
    let client =
        crate::proto::data::ClientConfigResponse::decode(response.body.as_slice()).unwrap();
    let origin_avatars = client
        .items
        .iter()
        .find(|item| item.name.as_deref() == Some("OriginAvatarsUrl"))
        .unwrap();
    assert_eq!(
        origin_avatars.value.as_deref(),
        Some("https://m.avatar.dm.origin.com")
    );
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn dashboards_send_security_headers_game_api_does_not() {
    let fx = fixture();
    for uri in ["/dashboard", "/userdash", "/dashboard/api/security/status"] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        let get = |name: &str| {
            response
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(get("x-content-type-options"), "nosniff", "{uri}");
        assert_eq!(get("referrer-policy"), "no-referrer", "{uri}");
        assert_eq!(get("x-frame-options"), "DENY", "{uri}");
        assert!(get("permissions-policy").contains("camera=()"), "{uri}");
        let csp = get("content-security-policy");
        assert!(csp.contains("default-src 'self'"), "{uri}: {csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{uri}: {csp}");
        assert!(csp.contains("object-src 'none'"), "{uri}: {csp}");
        // Inline skripty šablon musí dál fungovat.
        assert!(
            csp.contains("script-src 'self' 'unsafe-inline'"),
            "{uri}: {csp}"
        );
    }
    // Herní API hlavičkami nezatěžujeme (klient je nečeká).
    let response = call(&fx.app, "GET", "/health", &[], Body::empty()).await;
    assert!(response.headers.get("content-security-policy").is_none());
    assert!(response.headers.get("x-frame-options").is_none());
}
