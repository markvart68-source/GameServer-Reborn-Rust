//! Integrační testy herních rout Fáze 2 s dočasnou databází a daty.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use prost::Message;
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

fn user(mayhem_id: &str, user_id: i64, name: &str, token: &str) -> UserRecord {
    UserRecord {
        mayhem_id: Some(mayhem_id.to_owned()),
        user_id: Some(user_id),
        user_name: Some(name.to_owned()),
        user_access_token: Some(token.to_owned()),
        ..Default::default()
    }
}

fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-routes-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        starting_donuts: 25,
        admin_key: "test-admin-key".to_owned(),
        ..Config::default()
    };

    let db = Database::open_in_memory().unwrap();
    // Hráč A s uloženým městem, hráč B přítel, hráč C cizí.
    let mut a = user("111", 1001, "Homer", "token-a");
    let land_path = data_dir.join("111").join("111.land");
    std::fs::create_dir_all(land_path.parent().unwrap()).unwrap();
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        friend_data: Some(data::land_message::FriendData {
            name: Some("Homer".to_owned()),
            level: Some(5),
            last_played_time: Some(123),
            ..Default::default()
        }),
        all_friend_actions_count: Some(data::land_message::FriendActionCount {
            time: Some(999),
            count: Some(3),
            ..Default::default()
        }),
        ..Default::default()
    };
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    a.land_save_path = Some(land_path.to_string_lossy().into_owned());
    db.insert_user(&a).unwrap();
    db.insert_user(&user("222", 1002, "Marge", "token-b"))
        .unwrap();
    db.insert_user(&user("333", 1003, "Bart", "token-c"))
        .unwrap();
    db.insert_friend("111", "222", "accepted", 1_700_000_000)
        .unwrap();
    db.insert_friend("222", "111", "accepted", 1_700_000_000)
        .unwrap();

    let state = AppState::new(config, db, Arc::new(SessionManager::default()));
    let app = service(state.clone());
    Fixture { app, state, dir }
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("nucleus_token", token);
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

async fn call_admin(
    app: &AppService,
    method: &str,
    uri: &str,
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-admin-key", "test-admin-key")
        .body(body.into())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn land_token_and_roundtrip() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin";

    // Bez tokenu a se špatným tokenem.
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/111"),
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(text(&body).contains("MISSING_VALUE"));
    let (status, _) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/111"),
        Some("spatny"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/999"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Vytvoření a kontrola WholeLandToken.
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let created = data::WholeLandTokenResponse::decode(body.as_slice()).unwrap();
    let whole_land_token = created.token.clone().unwrap();
    assert!(!whole_land_token.is_empty());
    assert_eq!(created.conflict, Some(false));

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/checkToken/111/protoWholeLandToken/"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let checked = data::WholeLandTokenResponse::decode(body.as_slice()).unwrap();
    assert_eq!(checked.token.as_deref(), Some(whole_land_token.as_str()));

    // Uložení a načtení vlastního města.
    let new_land = data::LandMessage {
        id: Some("111".to_owned()),
        debug_land: Some(true),
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "PUT",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::from(new_land.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<WholeLandUpdateResponse/>"));

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let loaded = data::LandMessage::decode(body.as_slice()).unwrap();
    assert_eq!(loaded.id.as_deref(), Some("111"));
    assert_eq!(loaded.debug_land, Some(true));

    // Přítel smí město navštívit, cizí ne.
    let (status, _) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/111"),
        Some("token-b"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/111"),
        Some("token-c"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(text(&body).contains("Invalid AcessToken"));

    // Neexistující uživatel → prázdný land (200), jako originál.
    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/999"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let empty = data::LandMessage::decode(body.as_slice()).unwrap();
    assert_eq!(empty.id.as_deref(), Some("999"));

    // Smazání tokenu: špatný token v těle → result false, správný → true.
    let wrong = data::DeleteTokenRequest {
        token: Some("jiny".to_owned()),
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/deleteToken/111/protoWholeLandToken/"),
        Some("token-a"),
        Body::from(wrong.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        data::DeleteTokenResponse::decode(body.as_slice())
            .unwrap()
            .result,
        Some(false)
    );
    let right = data::DeleteTokenRequest {
        token: Some(whole_land_token),
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/deleteToken/111/protoWholeLandToken/"),
        Some("token-a"),
        Body::from(right.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        data::DeleteTokenResponse::decode(body.as_slice())
            .unwrap()
            .result,
        Some(true)
    );
}

#[tokio::test]
async fn currency_init_and_delta() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin";

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protocurrency/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let currency = data::CurrencyData::decode(body.as_slice()).unwrap();
    assert_eq!(currency.vc_balance, Some(25));
    assert_eq!(currency.vc_total_awarded, Some(25));

    let update = data::ExtraLandMessage {
        currency_delta: vec![data::extra_land_message::CurrencyDelta {
            id: Some(7),
            amount: Some(10),
            ..Default::default()
        }],
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/extraLandUpdate/111/protoland/"),
        Some("token-a"),
        Body::from(update.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = data::ExtraLandResponse::decode(body.as_slice()).unwrap();
    assert_eq!(response.processed_currency_delta.len(), 1);
    assert_eq!(response.processed_currency_delta[0].id, Some(7));

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protocurrency/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let currency = data::CurrencyData::decode(body.as_slice()).unwrap();
    assert_eq!(currency.vc_balance, Some(35));
}

#[tokio::test]
async fn friends_and_invitations_flow() {
    let fx = fixture();

    for uri in [
        "/friends/111/friends",
        "/2/users/111/friends",
        "/mh/games/111/friends",
        "/friends/2/users/111/friends",
    ] {
        let (status, body) = call(&fx.app, "GET", uri, None, Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["pagingInfo"]["totalSize"], 1, "{uri}");
        assert_eq!(json["entries"][0]["displayName"], "Marge", "{uri}");
        assert_eq!(json["entries"][0]["dateTime"], "2023-11-14T22:13:20.000Z");
    }

    // friendData přátel (B nemá land soubor, takže prázdné) a vlastní.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/friendData",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let own = data::GetFriendDataResponse::decode(body.as_slice()).unwrap();
    assert_eq!(own.friend_data.len(), 1);
    assert_eq!(
        own.friend_data[0]
            .friend_data
            .as_ref()
            .and_then(|d| d.name.as_deref()),
        Some("Homer")
    );

    // C pošle pozvánku A, A ji přijme, objeví se v seznamu přátel.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/friends/333/invitations/outbound/111",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &fx.app,
        "GET",
        "/2/users/111/invitations/inbound",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["entries"][0]["displayName"], "Bart");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/friends/333/invitations/outbound",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["entries"][0]["displayName"], "Homer");

    let (status, _) = call(
        &fx.app,
        "POST",
        "/friends/111/invitations/inbound/333",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(&fx.app, "GET", "/friends/111/friends", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 2);

    // Odebrání přítele.
    let (status, _) = call(
        &fx.app,
        "DELETE",
        "/friends/111/friends/333",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(&fx.app, "GET", "/friends/111/friends", None, Body::empty()).await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 1);
}

#[tokio::test]
async fn events_roundtrip_and_clear_on_save() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin/event/111/protoland/";

    let event = data::EventMessage {
        from_player_id: Some("222".to_owned()),
        to_player_id: Some("111".to_owned()),
        event_data: Some(data::event_message::EventData {
            display_name: Some("Marge".to_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        base,
        Some("token-b"),
        Body::from(event.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<WholeLandUpdateResponse/>"));

    let (status, body) = call(&fx.app, "GET", base, None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let events = data::EventsMessage::decode(body.as_slice()).unwrap();
    assert_eq!(events.event.len(), 1);
    assert_eq!(events.event[0].from_player_id.as_deref(), Some("222"));
    assert!(events.event[0].id.is_some());

    // Uložení města eventy smaže.
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        ..Default::default()
    };
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        Some("token-a"),
        Body::from(land.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&fx.app, "GET", base, None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let events = data::EventsMessage::decode(body.as_slice()).unwrap();
    assert!(events.event.is_empty());
}

#[tokio::test]
async fn config_platform_and_telemetry() {
    let fx = fixture();

    let (status, body) = call(&fx.app, "GET", "/mh/gameplayconfig", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let gameplay = data::GameplayConfigResponse::decode(body.as_slice()).unwrap();
    assert!(!gameplay.item.is_empty());

    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoClientConfig/",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let client = data::ClientConfigResponse::decode(body.as_slice()).unwrap();
    assert!(!client.items.is_empty());

    let (status, body) = call(&fx.app, "GET", "/mh/games/lobby/time", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<epochMilliseconds>"));

    // Director
    let (status, _) = call(
        &fx.app,
        "GET",
        "/director/api/android/getDirectionByPackage",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/director/api/android/getDirectionByPackage?packageId=com.ea.game.simpsons4_row",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["clientId"], "simpsons4-android-client");
    assert_eq!(json["mdmAppKey"], "simpsons-4-android");
    assert_eq!(json["serverData"][0]["value"], "http://127.0.0.1:4242");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/director/api/ios/getDirectionByBundle?bundleId=com.ea.simpsons4",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["clientId"], "simpsons4-ios-client");

    // User platform
    let (status, body) = call(
        &fx.app,
        "GET",
        "/user/api/android/getDeviceID",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["deviceId"].as_str().unwrap().len(), 64);
    assert_eq!(json["resultCode"], 0);

    let (status, body) = call(
        &fx.app,
        "GET",
        "/user/api/android/validateDeviceID?eadeviceid=abc",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["deviceId"], "abc");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/user/api/android/getAnonUid",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["uid"], 1_000_000_000_000_i64);

    // Telemetrie a tracking
    let (status, body) = call(
        &fx.app,
        "POST",
        "/mh/clienttelemetry",
        None,
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    let (status, body) = call(
        &fx.app,
        "POST",
        "/tracking/api/core/logEvent",
        None,
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");

    let log = data::ClientLogMessage {
        text: Some("test".to_owned()),
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/trackinglog",
        None,
        Body::from(log.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<URI>OK</URI>"));
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/trackingmetrics",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&fx.app, "POST", "/mh/userstats", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn users_and_admin() {
    let fx = fixture();

    let (status, body) = call(
        &fx.app,
        "PUT",
        "/mh/users?applicationUserId=1001",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let message = data::UsersResponseMessage::decode(body.as_slice()).unwrap();
    assert_eq!(message.user.and_then(|u| u.user_id).as_deref(), Some("111"));

    let (status, _) = call(
        &fx.app,
        "PUT",
        "/mh/users?applicationUserId=1001",
        Some("token-b"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = call(&fx.app, "GET", "/mh/users", Some("token-a"), Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<URI>/users/111</URI>"));

    // Admin inspect + reset timerů; bez klíče odmítnuto.
    let (status, _) = call(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/111",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = call_admin(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/111",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["id"], "111");
    assert_eq!(json["friendData"]["name"], "Homer");
    assert_eq!(json["full"]["id"], "111");

    let (status, body) = call_admin(
        &fx.app,
        "POST",
        "/mh/games/admin/resetTimers/111",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<URI>OK</URI>"));

    let (status, body) = call_admin(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/111",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["allFriendActionsCount"]["time"], "0");
    assert_eq!(json["allFriendActionsCount"]["count"], 0);

    let (status, _) = call_admin(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/999",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn server_status_middleware() {
    let fx = fixture();
    fx.state.running.store(false, Ordering::Relaxed);

    let (status, body) = call(&fx.app, "GET", "/mh/games/lobby/time", None, Body::empty()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(text(&body).contains("503 Service Temporarily Unavailable"));

    let (status, _) = call(&fx.app, "GET", "/", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&fx.app, "GET", "/health", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
}
