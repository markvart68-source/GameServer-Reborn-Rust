//! Společné pomocné funkce herních rout (Fáze 2).
//!
//! Formáty odpovědí kopírují originál včetně překlepu „AcessToken“
//! v některých routách – herní klient na textu chyby může záviset,
//! proto se nemění.

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use prost::Message;

use crate::app::AppState;

pub const XML: &str = "application/xml";
pub const PROTOBUF: &str = "application/x-protobuf";

/// `LAND_UPDATE_RESPONSE` originálu (včetně `\n` za deklarací).
pub const LAND_UPDATE_RESPONSE: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<WholeLandUpdateResponse/>";

pub const OK_RESOURCES_XML: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Resources><URI>OK</URI></Resources>";

/// Chybové XML ve formátu originálu:
/// `<?xml ...?><error code=".." type=".." field=".."/>`
pub fn xml_error(status: StatusCode, code: u16, kind: &str, field: &str) -> Response {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><error code=\"{code}\" type=\"{kind}\" field=\"{field}\"/>"
    );
    (status, [(header::CONTENT_TYPE, XML)], body).into_response()
}

pub fn missing_token() -> Response {
    xml_error(
        StatusCode::BAD_REQUEST,
        400,
        "MISSING_VALUE",
        "nucleus_token",
    )
}

pub fn not_found_mayhem() -> Response {
    xml_error(StatusCode::NOT_FOUND, 404, "NOT_FOUND", "mayhemId")
}

/// `ERROR_BAD_TOKEN` z land.controller.js (správně „AccessToken“).
pub fn bad_token() -> Response {
    xml_error(
        StatusCode::BAD_REQUEST,
        400,
        "BAD_REQUEST",
        "Invalid AccessToken for specified MayhemId",
    )
}

/// Varianta s překlepem „AcessToken“ z currency.controller.js
/// a GET protoland – zachována kvůli kompatibilitě.
pub fn bad_token_typo() -> Response {
    xml_error(
        StatusCode::BAD_REQUEST,
        400,
        "BAD_REQUEST",
        "Invalid AcessToken for specified MayhemId",
    )
}

pub fn xml_response(body: impl Into<String>) -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, XML)], body.into()).into_response()
}

pub fn protobuf_response<M: Message>(message: &M) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, PROTOBUF)],
        message.encode_to_vec(),
    )
        .into_response()
}

pub fn protobuf_bytes(bytes: Vec<u8>) -> Response {
    (StatusCode::OK, [(header::CONTENT_TYPE, PROTOBUF)], bytes).into_response()
}

/// Globální chybový handler originálu: 500 `Do'h! Error 500`.
pub fn internal_error() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Do'h! Error 500").into_response()
}

/// Token hráče z hlaviček, stejně jako originál:
/// `nucleus_token`, jinak `mh_auth_params`. Prázdná hodnota = chybí.
pub fn request_token(headers: &HeaderMap) -> Option<String> {
    for name in ["nucleus_token", "mh_auth_params"] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok())
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn now_secs() -> i64 {
    now_ms() / 1000
}

/// ISO 8601 UTC jako `Date.toISOString()` v JS (`...T...:... .000Z`),
/// bez další závislosti. Vstup je unix čas v sekundách.
pub fn iso8601_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (hour, minute, second) = (
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    );
    // Algoritmus civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

/// Spustí synchronní logiku handleru (rusqlite + souborové IO) mimo
/// async runtime. Panika/chyba tasku → 500 jako globální handler originálu.
pub async fn blocking<F>(f: F) -> Response
where
    F: FnOnce() -> Response + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(response) => response,
        Err(err) => {
            tracing::error!(%err, "handler task selhal");
            internal_error()
        }
    }
}

/// Ověří token proti `UserAccessToken` hráče. Vrací uživatele, nebo
/// chybovou odpověď ve formátu příslušné routy originálu.
/// `typo` volí variantu „AcessToken“ (currency, GET protoland).
///
/// Tokeny vydává connect (Fáze 3); ověření proti DB je 1:1
/// podle originálu, který JWT na herních routách nekontroluje.
pub fn authenticate(
    state: &AppState,
    mayhem_id: &str,
    headers: &HeaderMap,
    typo: bool,
) -> Result<crate::db::UserRecord, Response> {
    let Some(token) = request_token(headers) else {
        return Err(missing_token());
    };
    let user = match state.db.user_by_mayhem_id(mayhem_id) {
        Ok(Some(user)) => user,
        Ok(None) => return Err(not_found_mayhem()),
        Err(err) => {
            tracing::error!(%err, mayhem_id, "dotaz na uživatele selhal");
            return Err(internal_error());
        }
    };
    if user.user_access_token.as_deref() != Some(token.as_str()) {
        return Err(if typo { bad_token_typo() } else { bad_token() });
    }
    // Tvrdý ban: ani s dříve vydaným tokenem nesmí banovaný
    // hráč volat herní API (connect login odmítá zvlášť).
    if let Ok(access) = state.db.player_access(mayhem_id)
        && access.banned
    {
        return Err(xml_error(
            StatusCode::FORBIDDEN,
            403,
            "FORBIDDEN",
            "Account banned",
        ));
    }
    Ok(user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_matches_js_to_iso_string() {
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601_utc(1_700_000_000), "2023-11-14T22:13:20.000Z");
        assert_eq!(iso8601_utc(1_735_689_600), "2025-01-01T00:00:00.000Z");
        // Přestupný den.
        assert_eq!(iso8601_utc(1_709_164_800), "2024-02-29T00:00:00.000Z");
    }
}
