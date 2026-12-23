//! Integrační testy Fáze 5 · Provoz (moduly 24–27):
//! zálohy přes dashboard API, DLC cache, /metrics.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::Database;
use crate::session::SessionManager;

const ADMIN_KEY: &str = "test-admin-key";

struct Fixture {
    app: AppService,
    dir: PathBuf,
    data_dir: PathBuf,
    dlc_dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn fixture(upstream_url: String) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-ops-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    let dlc_dir = dir.join("dlc");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&dlc_dir).unwrap();
    std::fs::write(data_dir.join("note.txt"), b"v1").unwrap();
    std::fs::write(dlc_dir.join("local.txt"), b"local-dlc").unwrap();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: dir.join("backups"),
        dlc_directory: dlc_dir.clone(),
        dlc_upstream_url: upstream_url,
        ..Config::default()
    };
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    Fixture {
        app: service(state),
        dir,
        data_dir,
        dlc_dir,
    }
}

async fn call(
    app: &AppService,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, String) {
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
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn call_json(app: &AppService, path: &str, body: Value) -> (StatusCode, Value) {
    let (status, text) = call(
        app,
        "POST",
        path,
        &[
            ("x-admin-key", ADMIN_KEY),
            ("content-type", "application/json"),
        ],
        Body::from(body.to_string()),
    )
    .await;
    let value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text}));
    (status, value)
}

#[tokio::test]
async fn backup_create_restore_delete_via_dashboard_api() {
    let fx = fixture(String::new());

    // Bez admina zálohy nejsou dostupné.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/dashboard/api/backups/create",
        &[],
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, created) = call_json(
        &fx.app,
        "/dashboard/api/backups/create",
        json!({"reason": "manual"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let name = created["backup"]["name"].as_str().unwrap().to_owned();

    std::fs::write(fx.data_dir.join("note.txt"), b"v2").unwrap();
    let (status, restored) = call_json(
        &fx.app,
        "/dashboard/api/backups/restore",
        json!({"backupName": name}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored["success"], true);
    assert_eq!(std::fs::read(fx.data_dir.join("note.txt")).unwrap(), b"v1");

    let (status, list) = call(
        &fx.app,
        "GET",
        "/dashboard/api/backups/list",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_str(&list).unwrap();
    // Původní záloha + pre-restore záloha.
    assert_eq!(list["backupCount"], 2);
    assert!(list["lastBackupTime"].is_number());

    let (status, deleted) = call_json(
        &fx.app,
        "/dashboard/api/backups/delete",
        json!({"backupName": name}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["success"], true);
}

#[tokio::test]
async fn metrics_require_admin_and_report_http() {
    let fx = fixture(String::new());
    let (status, _) = call(&fx.app, "GET", "/health", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = call(&fx.app, "GET", "/metrics", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, text) = call(
        &fx.app,
        "GET",
        "/metrics",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("http_requests_total"), "{text}");
    assert!(text.contains("http_request_duration_ms"), "{text}");
    assert!(text.contains("connected_users"), "{text}");
    assert!(text.contains(r#"route="/health""#), "{text}");
}

#[tokio::test]
async fn dlc_serves_local_and_rejects_traversal() {
    let fx = fixture(String::new());
    let (status, text) = call(&fx.app, "GET", "/dlc/local.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "local-dlc");

    let (status, _) = call(&fx.app, "GET", "/dlc/missing.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = call(
        &fx.app,
        "GET",
        "/dlc/%2e%2e%2fdata%2fnote.txt",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Jednoduchý HTTP upstream pro test stažení DLC do cache.
fn spawn_upstream() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let body = b"downloaded-dlc";
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: text/plain\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).ok();
            stream.write_all(body).ok();
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn dlc_downloads_missing_file_from_upstream_into_cache() {
    let fx = fixture(spawn_upstream());
    let (status, text) = call(&fx.app, "GET", "/dlc/remote.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "downloaded-dlc");
    // Soubor je uložený v lokální cache.
    assert_eq!(
        std::fs::read(fx.dlc_dir.join("remote.txt")).unwrap(),
        b"downloaded-dlc"
    );
}
