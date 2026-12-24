//! Testy více účtů dashboardu s rolemi (admin/moderator),
//! pozvánek a oprávnění moderátora.

use std::path::PathBuf;
use std::sync::Arc;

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
const ADMIN_PASSWORD: &str = "admin-heslo-123";
const MOD_EMAIL: &str = "mod@example.com";
const MOD_PASSWORD: &str = "mod-heslo-12345";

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

fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-roles-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    let backup_dir = dir.join("backups");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: backup_dir,
        ..Config::default()
    };
    let config_path = dir.join("config.toml");
    config.save(&config_path).unwrap();
    let db = Database::open_in_memory().unwrap();
    db.insert_user(&UserRecord {
        mayhem_id: Some("111".to_owned()),
        user_id: Some(1001),
        user_name: Some("Homer".to_owned()),
        user_email: Some("homer@example.test".to_owned()),
        ..Default::default()
    })
    .unwrap();
    let state = AppState::new(config, db, Arc::new(SessionManager::default()))
        .with_config_path(config_path);
    let app = service(state.clone());
    Fixture { app, state, dir }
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
    fn cookie_pair(&self) -> String {
        let set_cookie = self
            .headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let pair = set_cookie.split(';').next().unwrap_or_default();
        assert!(
            pair.starts_with("adminSession="),
            "chybí session: {set_cookie}"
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
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    call(app, method, uri, &all, serde_json::to_vec(&body).unwrap()).await
}

async fn setup_admin(app: &AppService) -> String {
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
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    response.cookie_pair()
}

async fn login(app: &AppService, email: &str, password: &str) -> TestResponse {
    call_json(
        app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": email, "password": password}),
    )
    .await
}

/// Pozve účet a vrátí token z jednorázového odkazu.
async fn invite(app: &AppService, admin_cookie: &str, email: &str, role: &str) -> String {
    let response = call_json(
        app,
        "POST",
        "/dashboard/api/security/accounts/invite",
        &[("cookie", admin_cookie)],
        json!({"email": email, "role": role}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let path = response.json()["invite_path"].as_str().unwrap().to_owned();
    path.split("token=").nth(1).unwrap().to_owned()
}

async fn accept_invite(app: &AppService, token: &str, password: &str) -> TestResponse {
    call_json(
        app,
        "POST",
        "/dashboard/invite/accept",
        &[],
        json!({
            "token": token,
            "password": password,
            "password_confirm": password
        }),
    )
    .await
}

fn current_totp_code(secret_base32: &str) -> String {
    let secret = totp_rs::Secret::try_from_base32(secret_base32).unwrap();
    totp_rs::Builder::new()
        .with_algorithm(totp_rs::Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .build()
        .unwrap()
        .generate_current()
        .to_string()
}

#[tokio::test]
async fn moderator_invite_permissions_and_audit_role() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let admin_auth = [("cookie", admin.as_str())];

    // Setup podruhé nejde, ani pro další účet.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({"email": MOD_EMAIL, "password": MOD_PASSWORD, "password_confirm": MOD_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    // Pozvánka moderátora; před přijetím se přihlásit nejde.
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/accounts",
        &admin_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let accounts = response.json()["data"].as_array().unwrap().clone();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0]["email"], ADMIN_EMAIL);
    assert_eq!(accounts[0]["role"], "admin");
    assert_eq!(accounts[1]["email"], MOD_EMAIL);
    assert_eq!(accounts[1]["role"], "moderator");
    assert_eq!(accounts[1]["invite_pending"], true);
    assert!(
        !response.text().contains(&token),
        "token nesmí být v seznamu"
    );
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Špatný token neprojde, správný ano a podruhé už ne.
    let response = accept_invite(&fx.app, "spatny-token", MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let moderator = response.cookie_pair();
    let response = accept_invite(&fx.app, &token, "jine-heslo-12345").await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    // Aktivní účet nejde znovu pozvat (heslo by se přepsalo).
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/invite",
        &admin_auth,
        json!({"email": MOD_EMAIL, "role": "admin"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    let mod_auth = [("cookie", moderator.as_str())];

    // Moderátor čte a vidí vlastní roli.
    for uri in ["/dashboard", "/dashboard/users", "/dashboard/audit"] {
        let response = call(&fx.app, "GET", uri, &mod_auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["email"], MOD_EMAIL);
    assert_eq!(response.json()["role"], "moderator");

    // Jen pro admina: stránky i API vrací moderátorovi 403.
    for uri in ["/dashboard/config", "/dashboard/bulk"] {
        let response = call(&fx.app, "GET", uri, &mod_auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{uri}");
    }
    for (method, uri, body) in [
        ("GET", "/dashboard/api/config/get", json!({})),
        ("POST", "/dashboard/api/config/update", json!({})),
        ("POST", "/dashboard/api/config/restart", json!({})),
        (
            "POST",
            "/dashboard/api/backups/restore",
            json!({"backupName": "x"}),
        ),
        (
            "POST",
            "/dashboard/api/backups/delete",
            json!({"backupName": "x"}),
        ),
        (
            "POST",
            "/dashboard/api/users/delete",
            json!({"mayhemId": "111"}),
        ),
        (
            "POST",
            "/dashboard/api/users/update",
            json!({"mayhemId": "111", "field": "UserName", "newValue": "X"}),
        ),
        (
            "POST",
            "/dashboard/api/savefiles/delete",
            json!({"mayhemId": "111"}),
        ),
        ("POST", "/dashboard/api/logs/clear", json!({})),
        (
            "POST",
            "/dashboard/api/bulk/donuts",
            json!({"action": "add", "amount": 1, "scope": "all", "confirm": true}),
        ),
        ("POST", "/dashboard/api/general/start", json!({})),
        ("POST", "/dashboard/api/general/stop", json!({})),
        ("POST", "/dashboard/api/update/check", json!({})),
        ("POST", "/dashboard/api/update/apply", json!({})),
        ("GET", "/dashboard/api/security/accounts", json!({})),
        (
            "POST",
            "/dashboard/api/security/accounts/invite",
            json!({"email": "x@example.com", "role": "moderator"}),
        ),
        (
            "POST",
            "/dashboard/api/security/accounts/role",
            json!({"email": MOD_EMAIL, "role": "admin"}),
        ),
        (
            "POST",
            "/dashboard/api/security/accounts/delete",
            json!({"email": ADMIN_EMAIL}),
        ),
        (
            "POST",
            "/dashboard/api/event/schedules/delete",
            json!({"id": 1}),
        ),
    ] {
        let response = call_json(&fx.app, method, uri, &mod_auth, body).await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    // Nepřihlášený dostává dál 401, ne 403.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Bezpečné akce moderátor smí: ban/unban, whitelist,
    // event, vytvoření zálohy, čtení uživatelů.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/ban",
        &mod_auth,
        json!({"mayhemId": "111", "banned": true, "reason": "test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/ban",
        &mod_auth,
        json!({"mayhemId": "111", "banned": false, "reason": ""}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/whitelist",
        &mod_auth,
        json!({"mayhemId": "111", "whitelisted": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &mod_auth,
        json!({"timestamp": 0}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/create",
        &mod_auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());

    // Audit nese aktéra i roli.
    let audit = fx.state.db.list_audit_log(100).unwrap();
    let ban = audit.iter().find(|e| e.action == "user_ban").unwrap();
    assert_eq!(ban.actor, MOD_EMAIL);
    assert_eq!(ban.role, "moderator");
    let invite_entry = audit
        .iter()
        .find(|e| e.action == "admin_account_invite")
        .unwrap();
    assert_eq!(invite_entry.actor, ADMIN_EMAIL);
    assert_eq!(invite_entry.role, "admin");
    assert!(!invite_entry.detail.contains(&token));
    let accepted = audit
        .iter()
        .find(|e| e.action == "admin_invite_accepted")
        .unwrap();
    assert_eq!(accepted.actor, MOD_EMAIL);
    assert_eq!(accepted.role, "moderator");

    // x-admin-key je plný admin i vedle moderátorské session.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &[("cookie", moderator.as_str()), ("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/accounts",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
}

#[tokio::test]
async fn moderator_own_password_and_2fa_per_account() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    let response = accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    let moderator = response.cookie_pair();
    let mod_auth = [("cookie", moderator.as_str())];
    let admin_auth = [("cookie", admin.as_str())];

    // Moderátor si zapne vlastní 2FA; admina se to nedotkne.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/enable",
        &mod_auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let secret = response.json()["secret"].as_str().unwrap().to_owned();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/confirm",
        &mod_auth,
        json!({"code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(
        response.json()["recovery_codes"].as_array().unwrap().len(),
        8
    );

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &admin_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["totp_enabled"], false);
    assert_eq!(response.json()["role"], "admin");

    // Přihlášení moderátora vyžaduje druhý krok, admina ne.
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.json()["totp_required"], true);
    let pending = response
        .headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = login(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(response.json()["totp_required"], false);

    // Změna vlastního hesla moderátora admina neovlivní.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &mod_auth,
        json!({
            "current_password": MOD_PASSWORD,
            "new_password": "nove-mod-heslo-1"
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = login(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(response.status, StatusCode::OK);
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn role_change_delete_and_last_admin_guards() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let admin_auth = [("cookie", admin.as_str())];
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    let response = accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    let moderator = response.cookie_pair();
    let mod_auth = [("cookie", moderator.as_str())];

    // Vlastní roli/účet si admin nezmění; posledního admina
    // nelze degradovat ani přes jiného (zatím jediného) admina.
    for (uri, body) in [
        (
            "/dashboard/api/security/accounts/role",
            json!({"email": ADMIN_EMAIL, "role": "moderator"}),
        ),
        (
            "/dashboard/api/security/accounts/delete",
            json!({"email": ADMIN_EMAIL}),
        ),
        (
            "/dashboard/api/security/accounts/role",
            json!({"email": "neexistuje@example.com", "role": "admin"}),
        ),
    ] {
        let response = call_json(&fx.app, "POST", uri, &admin_auth, body).await;
        assert!(
            matches!(
                response.status,
                StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::CONFLICT
            ),
            "{uri}: {}",
            response.status
        );
    }

    // Povýšení moderátora platí okamžitě i pro jeho session.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/role",
        &admin_auth,
        json!({"email": MOD_EMAIL, "role": "admin"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Degradace zpět taky hned; pak odebrání účtu session zruší.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/role",
        &admin_auth,
        json!({"email": MOD_EMAIL, "role": "moderator"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/delete",
        &admin_auth,
        json!({"email": MOD_EMAIL}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Audit změn účtů s aktérem a rolí.
    let audit = fx.state.db.list_audit_log(100).unwrap();
    for action in ["admin_account_role", "admin_account_delete"] {
        let entry = audit.iter().find(|e| e.action == action).unwrap();
        assert_eq!(entry.actor, ADMIN_EMAIL, "{action}");
        assert_eq!(entry.role, "admin", "{action}");
        assert!(entry.detail.contains(MOD_EMAIL), "{action}");
    }
}
