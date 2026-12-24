//! Integrační testy provozu/bezpečnosti: rate limiting
//! herního API a ověřovacích kódů + audit log admin akcí.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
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
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn fixture(configure: impl FnOnce(&mut Config)) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-sec-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: dir.join("backups"),
        dlc_directory: dir.join("dlc"),
        ..Config::default()
    };
    configure(&mut config);
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    )
    .with_config_path(dir.join("config.toml"));
    Fixture {
        app: service(state.clone()),
        state,
        dir,
    }
}

async fn call(
    app: &AppService,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn insert_user(state: &AppState, mayhem_id: &str, email: &str, token: &str) {
    state
        .db
        .insert_user(&UserRecord {
            mayhem_id: Some(mayhem_id.to_owned()),
            user_id: Some(1_000_000_000_000 + mayhem_id.parse::<i64>().unwrap_or(1)),
            user_name: Some(format!("user-{mayhem_id}")),
            user_email: Some(email.to_owned()),
            user_access_token: Some(token.to_owned()),
            ..Default::default()
        })
        .unwrap();
}

#[tokio::test]
async fn game_api_rate_limit_429_per_ip_and_exclusions() {
    let fx = fixture(|config| config.rate_limit_game_per_minute = 3);

    for _ in 0..3 {
        let (status, _, _) = call(
            &fx.app,
            "GET",
            "/mh/games/lobby/time",
            &[("x-forwarded-for", "1.2.3.4")],
            Body::empty(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, headers, _) = call(
        &fx.app,
        "GET",
        "/mh/games/lobby/time",
        &[("x-forwarded-for", "1.2.3.4")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key("retry-after"));

    // Jiná IP má vlastní limit.
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/mh/games/lobby/time",
        &[("x-forwarded-for", "5.6.7.8")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Dashboard statika, health ani DLC se neomezují.
    for _ in 0..5 {
        for path in [
            "/health",
            "/dashboard/assets/dashboard.css",
            "/dlc/missing.txt",
        ] {
            let (status, _, _) = call(
                &fx.app,
                "GET",
                path,
                &[("x-forwarded-for", "1.2.3.4")],
                Body::empty(),
            )
            .await;
            assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "{path}");
        }
    }
}

#[tokio::test]
async fn rate_limit_zero_disables() {
    let fx = fixture(|config| {
        config.rate_limit_game_per_minute = 0;
        config.rate_limit_code_email_per_10_minutes = 0;
        config.rate_limit_code_ip_per_10_minutes = 0;
    });
    insert_user(&fx.state, "111", "homer@example.com", "token-111");
    for _ in 0..10 {
        let (status, _, _) = call(&fx.app, "GET", "/mh/games/lobby/time", &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK);
    }
    for _ in 0..5 {
        let (status, _, text) = call(
            &fx.app,
            "POST",
            "/userdash/api/sendCode",
            &[("content-type", "application/json")],
            Body::from(json!({"email": "homer@example.com"}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }
}

#[tokio::test]
async fn code_send_rate_limit_per_email() {
    let fx = fixture(|config| {
        config.rate_limit_code_email_per_10_minutes = 2;
        config.rate_limit_code_ip_per_10_minutes = 100;
    });
    insert_user(&fx.state, "111", "homer@example.com", "token-111");
    insert_user(&fx.state, "222", "marge@example.com", "token-222");

    for _ in 0..2 {
        let (status, _, _) = call(
            &fx.app,
            "POST",
            "/userdash/api/sendCode",
            &[("content-type", "application/json")],
            Body::from(json!({"email": "homer@example.com"}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, headers, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/sendCode",
        &[("content-type", "application/json")],
        Body::from(json!({"email": "homer@example.com"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key("retry-after"));

    // Jiný e-mail má vlastní limit.
    let (status, _, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/sendCode",
        &[("content-type", "application/json")],
        Body::from(json!({"email": "marge@example.com"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn code_send_rate_limit_per_ip_and_progreg() {
    let fx = fixture(|config| {
        config.rate_limit_code_email_per_10_minutes = 100;
        config.rate_limit_code_ip_per_10_minutes = 2;
    });
    insert_user(&fx.state, "111", "homer@example.com", "token-111");
    insert_user(&fx.state, "222", "marge@example.com", "token-222");
    insert_user(&fx.state, "333", "bart@example.com", "token-333");

    // progreg/code sdílí IP limit s userdash sendCode.
    let (status, _, _) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[
            ("content-type", "application/json"),
            ("authorization", "Bearer token-111"),
            ("x-forwarded-for", "9.9.9.9"),
        ],
        Body::from(json!({"codeType": "EMAIL", "email": "homer@example.com"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/sendCode",
        &[
            ("content-type", "application/json"),
            ("x-forwarded-for", "9.9.9.9"),
        ],
        Body::from(json!({"email": "marge@example.com"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, text) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[
            ("content-type", "application/json"),
            ("authorization", "Bearer token-333"),
            ("x-forwarded-for", "9.9.9.9"),
        ],
        Body::from(json!({"codeType": "EMAIL", "email": "bart@example.com"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["message"], "Too many requests");
}

#[tokio::test]
async fn audit_log_records_admin_actions_without_secrets() {
    let fx = fixture(|_| {});

    // Setup admin účtu vytvoří session i audit záznam.
    let (status, headers, _) = call(
        &fx.app,
        "POST",
        "/dashboard/setup",
        &[("content-type", "application/json")],
        Body::from(
            json!({
                "email": ADMIN_EMAIL,
                "password": ADMIN_PASSWORD,
                "password_confirm": ADMIN_PASSWORD,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    // Akce přes session cookie.
    for (path, body) in [
        ("/dashboard/api/general/stop", json!({})),
        ("/dashboard/api/general/start", json!({})),
        ("/dashboard/api/event/set", json!({"timestamp": 0})),
        (
            "/dashboard/api/config/update",
            json!({"verbose": false, "smtp_pass": "tajne-heslo-xyz"}),
        ),
    ] {
        let (status, _, text) = call(
            &fx.app,
            "POST",
            path,
            &[("content-type", "application/json"), ("cookie", &cookie)],
            Body::from(body.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{path}: {text}");
    }

    // Akce přes x-admin-key: donuty + smazání uživatele.
    insert_user(&fx.state, "111", "homer@example.com", "token-111");
    let (status, _, text) = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/setDonuts",
        &[
            ("content-type", "application/json"),
            ("x-admin-key", ADMIN_KEY),
        ],
        Body::from(json!({"mayhemId": "111", "donuts": 42}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _, _) = call(
        &fx.app,
        "POST",
        "/dashboard/api/users/delete",
        &[
            ("content-type", "application/json"),
            ("x-admin-key", ADMIN_KEY),
        ],
        Body::from(json!({"mayhemId": "111"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Audit API bez přihlášení není dostupné.
    let (status, _, _) = call(&fx.app, "GET", "/dashboard/api/audit", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, text) = call(
        &fx.app,
        "GET",
        "/dashboard/api/audit?limit=50",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !text.contains("tajne-heslo-xyz"),
        "audit nesmí obsahovat tajemství: {text}"
    );
    assert!(
        !text.contains(ADMIN_PASSWORD),
        "audit nesmí obsahovat heslo: {text}"
    );
    let body: Value = serde_json::from_str(&text).unwrap();
    let entries = body["data"].as_array().unwrap();
    let actions: Vec<&str> = entries
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    for expected in [
        "admin_setup",
        "server_stop",
        "server_start",
        "event_set",
        "config_update",
        "user_set_donuts",
        "user_delete",
    ] {
        assert!(
            actions.contains(&expected),
            "chybí {expected} v {actions:?}"
        );
    }
    // Nejnovější první; actor podle způsobu přihlášení.
    assert_eq!(entries[0]["action"], "user_delete");
    assert_eq!(entries[0]["actor"], "x-admin-key");
    let setup_entry = entries
        .iter()
        .find(|e| e["action"] == "admin_setup")
        .unwrap();
    assert_eq!(setup_entry["actor"], ADMIN_EMAIL);
    let config_entry = entries
        .iter()
        .find(|e| e["action"] == "config_update")
        .unwrap();
    assert!(
        config_entry["detail"]
            .as_str()
            .unwrap()
            .contains("smtp_pass"),
        "detail má obsahovat názvy klíčů: {config_entry}"
    );

    // Stránka audit logu v dashboardu.
    let (status, _, text) = call(
        &fx.app,
        "GET",
        "/dashboard/audit",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("Audit log"), "{text}");
}
