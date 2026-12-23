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
}
