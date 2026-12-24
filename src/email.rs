//! Modul 26 · E-maily.
//!
//! Originál neměl samostatný `email.js`; ověřovací kód posílal
//! inline přes nodemailer v identity a userdash controllerech
//! (předmět `Verification Code For The Simpsons: Tapped Out -
//! <kód>`, tělo `Your Code: <kód>`). Tady je odesílání na
//! jednom místě přes lettre; SMTP údaje jdou jen z konfigurace
//! / proměnných prostředí (`GSR_SMTP_*`), nikdy z požadavku.

use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use rand::RngExt;

use crate::config::Config;

#[derive(Debug, thiserror::Error)]
pub enum EmailError {
    #[error("neplatná e-mailová adresa {address:?}: {source}")]
    Address {
        address: String,
        #[source]
        source: lettre::address::AddressError,
    },
    #[error("sestavení e-mailu selhalo: {0}")]
    Build(#[from] lettre::error::Error),
    #[error("nastavení SMTP transportu selhalo: {0}")]
    Transport(#[from] lettre::transport::smtp::Error),
}

/// Pětimístný ověřovací kód jako `randomInt(10000, 99999)` originálu.
pub fn generate_code() -> i64 {
    rand::rng().random_range(10_000..=99_999)
}

/// Šablona ověřovacího e-mailu 1:1 podle originálu.
pub fn verification_code_message(from: &str, to: &str, code: i64) -> Result<Message, EmailError> {
    build_message(
        from,
        to,
        &format!("Verification Code For The Simpsons: Tapped Out - {code}"),
        &format!("Your Code: {code}"),
    )
}

pub fn build_message(
    from: &str,
    to: &str,
    subject: &str,
    body: &str,
) -> Result<Message, EmailError> {
    let from_mailbox = from.parse().map_err(|source| EmailError::Address {
        address: from.to_owned(),
        source,
    })?;
    let to_mailbox = to.parse().map_err(|source| EmailError::Address {
        address: to.to_owned(),
        source,
    })?;
    Ok(Message::builder()
        .from(from_mailbox)
        .to(to_mailbox)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body.to_owned())?)
}

/// Odešle ověřovací kód přes SMTP z konfigurace. Chyby se jen
/// logují (originál odpovídal 200 i při selhání odeslání).
pub async fn send_verification_code(config: &Config, email: &str, code: i64) {
    let message = match verification_code_message(&config.smtp_user, email, code) {
        Ok(message) => message,
        Err(err) => {
            tracing::error!(%err, "sestavení ověřovacího e-mailu selhalo");
            return;
        }
    };
    if let Err(err) = send_message(config, message).await {
        tracing::error!(%err, "odeslání ověřovacího e-mailu selhalo");
        metrics::counter!("emails_sent_total", "result" => "error").increment(1);
    } else {
        metrics::counter!("emails_sent_total", "result" => "ok").increment(1);
    }
}

/// Šablona upozornění na selhání zálohy (lokální i uploadu).
pub fn backup_failure_message(
    config: &Config,
    context: &str,
    detail: &str,
) -> Result<Message, EmailError> {
    build_message(
        &config.smtp_user,
        config.backup_alert_email.trim(),
        &format!("[{}] Záloha selhala ({context})", config.server_name),
        &format!(
            "Server {}: záloha selhala ({context}).\n\n{detail}\n\n\
             Lokální zálohy a podrobnosti najdeš v dashboardu (Backups) \
             a v logu serveru.",
            config.server_name
        ),
    )
}

/// Odešle upozornění na selhání zálohy, pokud je nastavený
/// příjemce (`backup_alert_email`) a zapnuté SMTP. Vrací true,
/// jen když e-mail skutečně odešel; chyby se jen logují
/// (upozornění nikdy nesmí shodit zálohování ani server).
pub async fn send_backup_failure_alert(config: &Config, context: &str, detail: &str) -> bool {
    if !config.use_smtp || config.backup_alert_email.trim().is_empty() {
        return false;
    }
    let message = match backup_failure_message(config, context, detail) {
        Ok(message) => message,
        Err(err) => {
            tracing::error!(%err, "sestavení upozornění na selhání zálohy selhalo");
            return false;
        }
    };
    match send_message(config, message).await {
        Ok(()) => {
            tracing::info!("upozornění na selhání zálohy odesláno e-mailem");
            metrics::counter!("emails_sent_total", "result" => "ok").increment(1);
            true
        }
        Err(err) => {
            tracing::error!(%err, "odeslání upozornění na selhání zálohy selhalo");
            metrics::counter!("emails_sent_total", "result" => "error").increment(1);
            false
        }
    }
}

async fn send_message(config: &Config, message: Message) -> Result<(), EmailError> {
    let credentials = Credentials::new(config.smtp_user.clone(), config.smtp_pass.clone());
    let builder = if config.smtp_secure {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&config.smtp_host)?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&config.smtp_host)?
    };
    let mailer = builder
        .port(config.smtp_port)
        .credentials(credentials)
        .build();
    mailer.send(message).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_template_matches_original() {
        let message =
            verification_code_message("server@example.test", "homer@example.test", 12345).unwrap();
        let raw = String::from_utf8(message.formatted()).unwrap();
        assert!(raw.contains("From: server@example.test"), "{raw}");
        assert!(raw.contains("To: homer@example.test"), "{raw}");
        assert!(
            raw.contains("Subject: Verification Code For The Simpsons: Tapped Out - 12345"),
            "{raw}"
        );
        assert!(raw.contains("Your Code: 12345"), "{raw}");
    }

    #[test]
    fn invalid_addresses_are_rejected() {
        assert!(verification_code_message("not-an-email", "homer@example.test", 1).is_err());
        assert!(verification_code_message("server@example.test", "nope", 1).is_err());
        for _ in 0..100 {
            assert!((10_000..=99_999).contains(&generate_code()));
        }
    }

    #[test]
    fn backup_failure_template_and_gating() {
        let mut config = Config {
            smtp_user: "server@example.test".to_owned(),
            backup_alert_email: "admin@example.test".to_owned(),
            ..Config::default()
        };
        let message = backup_failure_message(&config, "upload", "name=backup_x chyba 401").unwrap();
        let raw = String::from_utf8(message.formatted()).unwrap();
        assert!(raw.contains("To: admin@example.test"), "{raw}");
        // Předmět s diakritikou lettre MIME-enkóduje.
        assert!(raw.contains("selhala (upload)"), "{raw}");
        assert!(raw.contains("chyba 401"), "{raw}");

        // Bez SMTP / bez příjemce se nic neposílá (a nic nespadne).
        let runtime = tokio::runtime::Runtime::new().unwrap();
        assert!(!runtime.block_on(send_backup_failure_alert(&config, "upload", "x")));
        config.use_smtp = true;
        config.backup_alert_email = "  ".to_owned();
        assert!(!runtime.block_on(send_backup_failure_alert(&config, "upload", "x")));
        config.backup_alert_email = "not-an-email".to_owned();
        assert!(!runtime.block_on(send_backup_failure_alert(&config, "upload", "x")));
    }
}
