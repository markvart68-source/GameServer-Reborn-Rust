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

async fn admin_cookie(app: &AppService) -> String {
    let response = call_json(
        app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"key": ADMIN_KEY}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.text(), "Valid Key");
    let set_cookie = response.set_cookie();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    assert!(!set_cookie.contains(ADMIN_KEY), "cookie nesmí nést klíč");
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

    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("Admin key"));
    assert!(!response.text().contains("<h1>General</h1>"));

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"key": "wrong"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    assert_eq!(response.text(), "Invalid Key");

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let cookie = admin_cookie(&fx.app).await;
    for (path, heading) in [
        ("/dashboard", "<h1>General</h1>"),
        ("/dashboard/event", "<h1>Event</h1>"),
        ("/dashboard/users", "<h1>Users</h1>"),
        ("/dashboard/players", "<h1>Players</h1>"),
        ("/dashboard/savefiles", "<h1>Savefiles</h1>"),
        ("/dashboard/backups", "<h1>Backups</h1>"),
        ("/dashboard/config", "<h1>Configuration</h1>"),
        ("/dashboard/logs", "<h1>Logs</h1>"),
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

    // Kompatibilní hlavička i původní cookie stále fungují.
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
    assert_eq!(response.status, StatusCode::OK);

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

    let (content_type, multipart) =
        multipart_body(&[("mayhemId", "222")], Some(b"marge-uploaded-town"));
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
    assert_eq!(response.body, b"marge-uploaded-town");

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

    let response = call(&fx.app, "GET", "/userdash", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("You are not logged in."));
    let response = call(&fx.app, "GET", "/userdash/login", &[], Body::empty()).await;
    assert!(response.text().contains("<h1>Login</h1>"));
    let response = call(&fx.app, "GET", "/userdash/signup", &[], Body::empty()).await;
    assert!(response.text().contains("<h1>Sign up</h1>"));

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
    assert!(response.text().contains("<h1>User Dashboard</h1>"));
    assert!(!response.text().contains("You are not logged in."));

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

    let (content_type, multipart) = multipart_body(&[], Some(b"lisa-town-bytes"));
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
    assert_eq!(response.body, b"lisa-town-bytes");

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
