//! Integrace s Project Springfield / TSTO API (https://tsto.app/docs).
//!
//! Používáme `POST /api/auth/sendCode`, protože odpověď obsahuje
//! kód, který si ukládáme a ověřujeme lokálně. Novější
//! `generateCode` kód v odpovědi nevrací, proto se nepoužívá.
//! API klíč se nikdy neloguje (chyby reqwestu se logují bez URL).

use serde_json::Value;

use crate::app::AppState;

pub const TSTO_BASE_URL: &str = "https://tsto.app";
const TIMEOUT_SECS: u64 = 15;

/// Query parametry sendCode podle dokumentace.
pub fn send_code_params<'a>(
    api_key: &'a str,
    email: &'a str,
    team: &'a str,
    username: &'a str,
) -> [(&'static str, &'a str); 4] {
    [
        ("apikey", api_key),
        ("emailAddress", email),
        ("teamName", team),
        ("username", username),
    ]
}

/// Vytáhne kód z odpovědi sendCode (`code` jako číslo i string).
pub fn parse_send_code_response(data: &Value) -> Option<i64> {
    data.get("code").and_then(|c| {
        c.as_i64()
            .or_else(|| c.as_str().and_then(|s| s.trim().parse().ok()))
    })
}

/// Platnost klíče z odpovědi handshake (`{"valid": true}`).
pub fn parse_handshake_response(data: &Value) -> Option<bool> {
    data.get("valid").and_then(Value::as_bool)
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

fn log_err(err: reqwest::Error, what: &str) {
    // without_url: URL obsahuje apikey v query, nesmí do logu.
    tracing::error!(error = %err.without_url(), "{what}");
}

/// Pošle ověřovací kód přes TSTO API a uloží ho do DB (UserCred),
/// stejně jako originál. Selhání se jen loguje.
pub async fn send_code(state: &AppState, email: &str) {
    let username = {
        let db = state.db.clone();
        let email_owned = email.to_owned();
        tokio::task::spawn_blocking(move || {
            db.user_by_email(&email_owned)
                .ok()
                .flatten()
                .and_then(|u| u.user_name)
                .filter(|n| !n.trim().is_empty())
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| email.split('@').next().unwrap_or("player").to_owned())
    };
    let result = client()
        .post(format!("{TSTO_BASE_URL}/api/auth/sendCode"))
        .query(&send_code_params(
            &state.config.tsto_api_key,
            email,
            &state.config.tsto_api_team,
            &username,
        ))
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await;
    match result {
        Ok(response) => {
            let status = response.status();
            match response.json::<Value>().await {
                Ok(data) => match parse_send_code_response(&data) {
                    Some(code) => {
                        let db = state.db.clone();
                        let email = email.to_owned();
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Err(err) = db.update_cred_by_email(&email, code) {
                                tracing::error!(%err, "uložení ověřovacího kódu selhalo");
                            }
                        })
                        .await;
                    }
                    None => {
                        tracing::error!(%status, "TSTO API odpověď neobsahuje kód");
                    }
                },
                Err(err) => log_err(err, "TSTO API vrátila neplatnou odpověď"),
            }
        }
        Err(err) => log_err(err, "volání TSTO API (sendCode) selhalo"),
    }
}

/// Ověří platnost API klíče přes GET /api/handshake.
/// Ok(true/false) = klíč platný/neplatný, Err = síť/odpověď.
pub async fn handshake(api_key: &str) -> Result<bool, String> {
    let response = client()
        .get(format!("{TSTO_BASE_URL}/api/handshake"))
        .query(&[("apikey", api_key)])
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await
        .map_err(|err| err.without_url().to_string())?;
    let status = response.status();
    let data: Value = response
        .json()
        .await
        .map_err(|err| err.without_url().to_string())?;
    parse_handshake_response(&data)
        .ok_or_else(|| format!("neočekávaná odpověď handshake (HTTP {status})"))
}

/// Best-effort upozornění na smazání účtu (wipeNotice).
/// Selhání se jen loguje, smazání účtu nikdy neblokuje.
pub async fn wipe_notice(state: &AppState, email: &str, wiped_by: &str) {
    if !state.config.use_tsto_api || !state.config.tsto_wipe_notice_enabled {
        return;
    }
    let source = if state.config.tsto_api_team.trim().is_empty() {
        state.config.server_name.clone()
    } else {
        state.config.tsto_api_team.clone()
    };
    let result = client()
        .post(format!("{TSTO_BASE_URL}/api/account/wipeNotice"))
        .query(&[
            ("emailAddress", email),
            ("wipedBy", wiped_by),
            ("source", source.as_str()),
            ("deletedItems", "Town save data,Login tokens"),
        ])
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await;
    match result {
        Ok(response) if response.status().is_success() => {
            tracing::info!("TSTO wipeNotice odesláno");
        }
        Ok(response) => {
            tracing::warn!(status = %response.status(), "TSTO wipeNotice odmítnuto");
        }
        Err(err) => log_err(err, "TSTO wipeNotice selhalo"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn send_code_params_match_docs() {
        let params = send_code_params("KEY", "a@b.cz", "Team", "homer");
        assert_eq!(
            params,
            [
                ("apikey", "KEY"),
                ("emailAddress", "a@b.cz"),
                ("teamName", "Team"),
                ("username", "homer"),
            ]
        );
    }

    #[test]
    fn parse_send_code_mock_responses() {
        // Ukázka z dokumentace: code jako string.
        let docs = json!({"status":200,"message":"Authentication code sent successfully","target":"email","code":"12345"});
        assert_eq!(parse_send_code_response(&docs), Some(12345));
        // Číselná varianta.
        assert_eq!(
            parse_send_code_response(&json!({"code": 67890})),
            Some(67890)
        );
        // Chybová odpověď bez kódu.
        assert_eq!(
            parse_send_code_response(&json!({"status":401,"message":"Invalid API key"})),
            None
        );
        assert_eq!(parse_send_code_response(&json!({})), None);
    }

    #[test]
    fn parse_handshake_mock_responses() {
        assert_eq!(
            parse_handshake_response(&json!({"valid": true})),
            Some(true)
        );
        assert_eq!(
            parse_handshake_response(&json!({"valid": false})),
            Some(false)
        );
        assert_eq!(parse_handshake_response(&json!({"error": "x"})), None);
    }
}
