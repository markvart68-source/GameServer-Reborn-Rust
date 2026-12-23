//! Integrační testy Fáze 3 (connect, probe, identity, návštěvy).

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use serde_json::Value;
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

fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-auth-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        starting_uid: 1000,
        starting_mid: "2000".to_owned(),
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

fn json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

fn sig(payload: &str) -> String {
    format!("{}.podpis", URL_SAFE_NO_PAD.encode(payload))
}

#[tokio::test]
async fn probe_returns_empty_body() {
    let fx = fixture();
    for uri in ["/probe", "/probe/"] {
        let (status, body) = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.is_empty(), "{uri}");
    }
}

#[tokio::test]
async fn anonymous_connect_token_and_tokeninfo_flow() {
    let fx = fixture();
    let auth_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_anonymous&sig={}",
        sig(r#"{"advertisingId":"device-1"}"#)
    );
    let (status, body) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let first = json(&body);
    let code = first["code"].as_str().unwrap().to_owned();
    let token = first["lnglv_token"].as_str().unwrap().to_owned();
    assert!(!code.is_empty() && !token.is_empty());

    // Stejné zařízení dostane stejný účet, nový se nevytvoří.
    let (status, body) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body), first);
    assert_eq!(fx.state.db.user_count().unwrap(), 1);
    // Session se při přihlášení sleduje.
    assert_eq!(fx.state.sessions.active_player_count(), 1);

    // Výměna code za access_token + podepsaný id_token.
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("/connect/token?grant_type=authorization_code&code={code}"),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tokens = json(&body);
    assert_eq!(tokens["access_token"], token);
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["refresh_token"], "NotImplemented");
    assert_eq!(tokens["expires_in"], 368_435_455);

    let id_token = tokens["id_token"].as_str().unwrap();
    let mut validation = jsonwebtoken::Validation::default();
    validation.set_audience(&["simpsons4-android-client"]);
    validation.set_issuer(&["accounts.ea.com"]);
    let decoded = jsonwebtoken::decode::<Value>(
        id_token,
        &jsonwebtoken::DecodingKey::from_secret(fx.state.config.jwt_secret.as_bytes()).unwrap(),
        &validation,
    )
    .unwrap();
    assert_eq!(decoded.claims["pid_id"], "1001");
    assert_eq!(decoded.claims["persona_id"], 1001);
    assert_eq!(decoded.claims["pid_type"], "AUTHENTICATOR_ANONYMOUS");
    assert_eq!(
        decoded.claims["exp"].as_i64().unwrap() - decoded.claims["iat"].as_i64().unwrap(),
        368_435_455
    );

    // tokeninfo s volitelnými hlavičkami.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/tokeninfo",
        &[
            ("access_token", &token),
            ("x-check-underage", "true"),
            ("x-include-authenticators", "true"),
            ("x-include-stopprocess", "true"),
            ("x-include-tid", "true"),
        ],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let info = json(&body);
    assert_eq!(info["client_id"], "long_live_token");
    assert_eq!(info["pid_id"], "1001");
    assert_eq!(info["is_underage"], false);
    assert_eq!(info["stopProcess"], "OFF");
    assert_eq!(info["telemetry_id"], 1001);
    assert_eq!(info["authenticators"].as_array().unwrap().len(), 1);

    // Chybové větve.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/connect/token?grant_type=authorization_code&code=neexistuje",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code&authenticator_login_type=neznamy",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Unknown authenticator_login_type");
}

#[tokio::test]
async fn email_connect_and_ea_account_login() {
    let fx = fixture();
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code%20lnglv_token&email=Homer@Example.cz",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let created = json(&body);
    let user = fx
        .state
        .db
        .user_by_email("Homer@Example.cz")
        .unwrap()
        .unwrap();
    assert!(user.user_name.unwrap().starts_with("homer_"));
    assert_eq!(user.mayhem_id.as_deref(), Some("2001"));

    // EA account login přes sig; bez SMTP se cred nekontroluje.
    let login_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_ea_account&sig={}",
        sig(r#"{"email":"Homer@Example.cz","cred":12345,"advertisingId":"device-9"}"#)
    );
    let (status, body) = call(&fx.app, "GET", &login_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body), created);
    let user = fx
        .state
        .db
        .user_by_email("Homer@Example.cz")
        .unwrap()
        .unwrap();
    assert_eq!(user.advertising_id.as_deref(), Some("device-9"));

    // Neznámý e-mail a chybějící sig.
    let uri = format!(
        "/connect/auth?response_type=code&authenticator_login_type=mobile_ea_account&sig={}",
        sig(r#"{"email":"nikdo@example.cz"}"#)
    );
    let (status, _) = call(&fx.app, "GET", &uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code&authenticator_login_type=mobile_ea_account",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Missing field: sig");
}

fn seed_user(fx: &Fixture, mayhem_id: &str, user_id: i64, name: &str, token: &str) {
    fx.state
        .db
        .insert_user(&UserRecord {
            mayhem_id: Some(mayhem_id.to_owned()),
            user_id: Some(user_id),
            user_name: Some(name.to_owned()),
            user_email: Some(format!("{name}@example.cz")),
            user_access_token: Some(token.to_owned()),
            ..Default::default()
        })
        .unwrap();
}

#[tokio::test]
async fn identity_personas_geo_links_and_progreg() {
    let fx = fixture();
    seed_user(&fx, "111", 1001, "Homer", "token-a");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/1001/personas",
        &[("authorization", "Bearer token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let personas = json(&body);
    assert_eq!(personas["personas"]["persona"][0]["displayName"], "Homer");
    assert_eq!(
        personas["personas"]["persona"][0]["namespaceName"],
        "cem_ea_id"
    );

    // Špatný token a chybějící hlavička.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/1001/personas",
        &[("authorization", "Bearer spatny")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Tokens do not match");
    let (status, _) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/1001/personas",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Anonymní varianta + prázdné pid.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/me/personas/1001",
        &[("authorization", "Bearer token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["persona"]["anonymousId"], "user");
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids//personas",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json(&body)["error"], "not_found");

    // Hledání person (přesné i wildcard) a prázdný výsledek.
    for uri in [
        "/proxy/identity/personas?displayName=Homer",
        "/proxy/identity/personas?displayName=Hom*",
    ] {
        let (status, body) = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(json(&body)["personas"]["persona"][0]["mayhemId"], "111");
    }
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/personas?displayName=Nikdo",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        json(&body)["personas"]["persona"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Geo/age a links.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/geoagerequirements",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["geoAgeRequirements"]["country"], "NO");
    assert_eq!(json(&body)["geoAgeRequirements"]["minLegalRegAge"], 13);

    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/links",
        &[("authorization", "Bearer token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json(&body)["pidGamePersonaMappings"]["pidGamePersonaMapping"][0]["personaId"],
        1001
    );

    // progreg/code bez SMTP/TSTO: validace a prázdné 200.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[("authorization", "Bearer token-a")],
        Body::from(r#"{"codeType":"EMAIL","email":"Homer@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[("authorization", "Bearer token-a")],
        Body::from(r#"{"codeType":"SMS","email":"Homer@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Invalid codeType");
}

#[tokio::test]
async fn identity_invitations_flow() {
    let fx = fixture();
    seed_user(&fx, "111", 1001, "Homer", "token-a");
    seed_user(&fx, "222", 1002, "Marge", "token-b");

    // Homer pozve Marge přes identity invitations.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/invitations",
        &[("nucleus_token", "token-a")],
        Body::from(r#"{"toId":"222"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["status"], "pending");

    // Marge vidí příchozí, Homer odchozí.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/invitations/inbound",
        &[("nucleus_token", "token-b")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let inbound = json(&body);
    assert_eq!(inbound["pagingInfo"]["totalSize"], 1);
    assert_eq!(inbound["entries"][0]["displayName"], "Homer");
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/invitations/outbound",
        &[("nucleus_token", "token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["entries"][0]["displayName"], "Marge");

    // Marge potvrdí, pak Homera smaže.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/friends/confirmInvitation",
        &[("nucleus_token", "token-b")],
        Body::from(r#"{"fromId":"111"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["status"], "accepted");
    assert!(fx.state.db.is_accepted_friend("111", "222").unwrap());

    let (status, _) = call(
        &fx.app,
        "POST",
        "/proxy/identity/friends/deleteFriend",
        &[("nucleus_token", "token-b")],
        Body::from(r#"{"friendId":"111"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!fx.state.db.is_accepted_friend("111", "222").unwrap());

    // inviteFriend vrací XML, neznámý friends endpoint 404.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/friends/inviteFriend",
        &[("nucleus_token", "token-a")],
        Body::from(r#"{"toId":"222"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("<status>pending</status>")
    );
    let (status, _) = call(
        &fx.app,
        "GET",
        "/proxy/identity/friends/neexistuje",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Bez tokenu 401.
    let (status, _) = call(
        &fx.app,
        "GET",
        "/proxy/identity/invitations/inbound",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn friend_land_visit_is_recorded() {
    let fx = fixture();
    seed_user(&fx, "111", 1001, "Homer", "token-a");
    seed_user(&fx, "222", 1002, "Marge", "token-b");
    fx.state
        .db
        .insert_friend("222", "111", "accepted", 1)
        .unwrap();
    fx.state
        .db
        .insert_friend("111", "222", "accepted", 1)
        .unwrap();

    // Homerovo město na disku.
    let land_dir = fx.state.config.data_directory.join("111");
    std::fs::create_dir_all(&land_dir).unwrap();
    let land_path = land_dir.join("111.land");
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        ..Default::default()
    };
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    fx.state
        .db
        .update_land_save_path("111", &land_path.to_string_lossy())
        .unwrap();

    // Marge navštíví Homerovo město.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-b")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let decoded = data::LandMessage::decode(body.as_slice()).unwrap();
    assert!(
        decoded
            .friend_list_data
            .iter()
            .any(|f| f.friend_id.as_deref() == Some("222"))
    );
    let visitors = crate::friend_visits::get_friend_visitors(&fx.state.db, "111", 50);
    assert_eq!(visitors.len(), 1);
    assert_eq!(visitors[0].visitor_mayhem_id, "222");
}
