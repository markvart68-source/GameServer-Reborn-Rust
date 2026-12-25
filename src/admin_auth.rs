//! Přihlášení do admin dashboardu e-mailem, heslem a 2FA (TOTP).
//!
//! Účtů může být víc, každý s rolí [`AdminRole`]: `admin` smí
//! vše, `moderator` jen číst a bezpečné akce (ban/whitelist,
//! donuty, reset timerů, event, vytvoření zálohy) – nesmí
//! konfiguraci, obnovu/mazání záloh, mazání hráčů/měst/logů,
//! hromadné akce, start/stop/restart serveru, aktualizace ani
//! správu účtů. Heslo se ukládá jen jako argon2id hash (PHC
//! string), TOTP secret jako base32 a záložní kódy jen jako
//! SHA-256 hashe. Účty žijí v tabulce `AdminAccount`
//! v `users.db` (viz [`crate::db`]); nový účet zakládá admin
//! pozvánkou s jednorázovým odkazem (v DB jen SHA-256 hash
//! tokenu), heslo si pozvaný nastaví sám. Tady jsou čisté
//! pomocné funkce a rate limiter přihlašovacích pokusů.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use rand::RngExt;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Minimální délka admin hesla.
pub const MIN_PASSWORD_LEN: usize = 10;
/// Issuer v otpauth URI / autentizační aplikaci.
pub const TOTP_ISSUER: &str = "Project Eden";
/// Počet vygenerovaných záložních kódů.
pub const RECOVERY_CODE_COUNT: usize = 8;
/// Platnost pozvánkového odkazu pro nový účet (7 dní).
pub const INVITE_TTL_SECS: i64 = 7 * 24 * 3600;

/// Role účtu admin dashboardu. V DB se ukládá jako text
/// (`admin` / `moderator`); neznámá hodnota se při čtení
/// bere jako `moderator` (nejmenší oprávnění).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminRole {
    Admin,
    Moderator,
}

impl AdminRole {
    pub fn as_str(self) -> &'static str {
        match self {
            AdminRole::Admin => "admin",
            AdminRole::Moderator => "moderator",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "admin" => Some(AdminRole::Admin),
            "moderator" => Some(AdminRole::Moderator),
            _ => None,
        }
    }

    pub fn is_admin(self) -> bool {
        self == AdminRole::Admin
    }
}

/// SHA-256 hash pozvánkového tokenu (v DB se ukládá jen hash,
/// samotný token se ukáže adminovi jen jednou při vytvoření
/// pozvánky a pozvaný ho použije v jednorázovém odkazu).
pub fn invite_token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.trim().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Hash hesla argon2id (PHC string se solí a parametry).
pub fn hash_password(password: &str) -> Result<String, String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|err| format!("hashování hesla selhalo: {err}"))
}

/// Ověří heslo proti uloženému PHC hashi.
pub fn verify_password(password: &str, stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Jednoduchá validace e-mailu účtu dashboardu (e-mail
/// slouží jako přihlašovací jméno).
pub fn valid_email(email: &str) -> bool {
    let email = email.trim();
    if email.len() < 3 || email.len() > 254 || email.contains(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
}

/// Nový náhodný TOTP secret (160 bitů) v base32 pro uložení
/// i ruční zadání do autentizační aplikace.
pub fn generate_totp_secret() -> Zeroizing<String> {
    Zeroizing::new(totp_rs::Secret::generate().to_base32())
}

fn totp(secret_base32: &str, account_email: &str) -> Option<totp_rs::Totp> {
    let secret = totp_rs::Secret::try_from_base32(secret_base32).ok()?;
    totp_rs::Builder::new()
        .with_algorithm(totp_rs::Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .with_account_name(account_email)
        .with_issuer(Some(TOTP_ISSUER))
        .build()
        .ok()
}

/// otpauth:// URI pro autentizační aplikaci (QR kód).
pub fn totp_uri(secret_base32: &str, account_email: &str) -> Option<String> {
    totp(secret_base32, account_email)?.to_url().ok()
}

/// Ověří 6místný TOTP kód v daném čase (unix sekundy),
/// s tolerancí jednoho kroku (30 s) na obě strany.
pub fn verify_totp_at(secret_base32: &str, account_email: &str, code: &str, time: u64) -> bool {
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    totp(secret_base32, account_email).is_some_and(|totp| totp.check(code, time).is_some())
}

/// Ověří TOTP kód pro aktuální čas.
pub fn verify_totp(secret_base32: &str, account_email: &str, code: &str) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    verify_totp_at(secret_base32, account_email, code, now)
}

/// QR kód otpauth URI jako SVG (bonus k ručnímu zadání secretu).
pub fn qr_svg(uri: &str) -> Option<String> {
    let code = qrcode::QrCode::new(uri.as_bytes()).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color>()
            .min_dimensions(220, 220)
            .dark_color(qrcode::render::svg::Color("#000000"))
            .light_color(qrcode::render::svg::Color("#ffffff"))
            .build(),
    )
}

/// Normalizace záložního kódu: velká písmena bez pomlček/mezer,
/// aby šel zadat s pomlčkou i bez ní.
pub fn normalize_recovery_code(code: &str) -> Zeroizing<String> {
    Zeroizing::new(
        code.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .flat_map(char::to_uppercase)
            .collect(),
    )
}

/// SHA-256 hash záložního kódu (v DB se ukládá jen hash).
pub fn recovery_code_hash(code: &str) -> String {
    let digest = Sha256::digest(normalize_recovery_code(code).as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Vygeneruje záložní kódy ve tvaru `XXXX-XXXX-XXXX`
/// (zobrazí se uživateli jen jednou při vytvoření).
pub fn generate_recovery_codes() -> Vec<Zeroizing<String>> {
    const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    (0..RECOVERY_CODE_COUNT)
        .map(|_| {
            let chars: Vec<char> = (0..12)
                .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
                .collect();
            Zeroizing::new(format!(
                "{}-{}-{}",
                chars[0..4].iter().collect::<String>(),
                chars[4..8].iter().collect::<String>(),
                chars[8..12].iter().collect::<String>()
            ))
        })
        .collect()
}

/// Rate limiter přihlášení: po [`MAX_FAILURES`] neúspěších
/// v okně [`FAILURE_WINDOW`] se klíč (IP a e-mail zvlášť)
/// zamkne na [`LOCK_DURATION`]. Úspěch počítadlo maže.
pub const MAX_FAILURES: u32 = 5;
pub const FAILURE_WINDOW: Duration = Duration::from_secs(15 * 60);
pub const LOCK_DURATION: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone)]
struct Attempts {
    failures: u32,
    first_failure: Instant,
    locked_until: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct LoginRateLimiter {
    entries: HashMap<String, Attempts>,
}

impl LoginRateLimiter {
    /// Zbývající doba zámku pro některý z klíčů, pokud je zamčený.
    pub fn locked_for(&mut self, keys: &[&str]) -> Option<Duration> {
        let now = Instant::now();
        self.entries.retain(|_, attempts| {
            attempts.locked_until.is_some_and(|until| until > now)
                || now.duration_since(attempts.first_failure) < FAILURE_WINDOW
        });
        keys.iter()
            .filter_map(|key| self.entries.get(*key))
            .filter_map(|attempts| attempts.locked_until)
            .filter(|until| *until > now)
            .map(|until| until.duration_since(now))
            .max()
    }

    /// Zaznamená neúspěch pro všechny klíče; vrací true,
    /// pokud tím některý klíč právě přešel do zámku.
    pub fn record_failure(&mut self, keys: &[&str]) -> bool {
        let now = Instant::now();
        let mut newly_locked = false;
        for key in keys {
            let attempts = self.entries.entry((*key).to_owned()).or_insert(Attempts {
                failures: 0,
                first_failure: now,
                locked_until: None,
            });
            if now.duration_since(attempts.first_failure) >= FAILURE_WINDOW
                && attempts.locked_until.is_none_or(|until| until <= now)
            {
                attempts.failures = 0;
                attempts.first_failure = now;
                attempts.locked_until = None;
            }
            attempts.failures += 1;
            if attempts.failures >= MAX_FAILURES && attempts.locked_until.is_none() {
                attempts.locked_until = Some(now + LOCK_DURATION);
                newly_locked = true;
            }
        }
        newly_locked
    }

    /// Úspěšné přihlášení maže počítadla pro dané klíče.
    pub fn record_success(&mut self, keys: &[&str]) {
        for key in keys {
            self.entries.remove(*key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_roundtrip() {
        let hash = hash_password("spravne-heslo-123").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(!hash.contains("spravne-heslo"));
        assert!(verify_password("spravne-heslo-123", &hash));
        assert!(!verify_password("spatne-heslo-123", &hash));
        assert!(!verify_password("spravne-heslo-123", "nesmysl"));
    }

    #[test]
    fn email_validation() {
        assert!(valid_email("admin@example.com"));
        assert!(!valid_email("admin"));
        assert!(!valid_email("admin@"));
        assert!(!valid_email("@example.com"));
        assert!(!valid_email("a b@example.com"));
        assert!(!valid_email("admin@example"));
    }

    #[test]
    fn totp_known_vector() {
        // RFC 6238: secret "12345678901234567890" (ASCII),
        // čas 59 s → 8místný kód 94287082, 6místný tedy 287082.
        let secret = totp_rs::Secret::from(b"12345678901234567890".to_vec()).to_base32();
        assert!(verify_totp_at(&secret, "admin@example.com", "287082", 59));
        // Tolerance jednoho kroku: stejný kód platí i v dalším kroku.
        assert!(verify_totp_at(&secret, "admin@example.com", "287082", 89));
        assert!(!verify_totp_at(&secret, "admin@example.com", "287082", 119));
        assert!(!verify_totp_at(&secret, "admin@example.com", "000000", 59));
        assert!(!verify_totp_at(&secret, "admin@example.com", "28708", 59));
        let uri = totp_uri(&secret, "admin@example.com").unwrap();
        assert!(uri.starts_with("otpauth://totp/"), "{uri}");
        assert!(uri.contains(&secret), "{uri}");
    }

    #[test]
    fn recovery_codes_format_and_hash() {
        let codes = generate_recovery_codes();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        for code in &codes {
            assert_eq!(code.len(), 14, "{}", **code);
            // Hash nezávisí na pomlčkách a velikosti písmen.
            assert_eq!(
                recovery_code_hash(code),
                recovery_code_hash(&code.replace('-', "").to_lowercase())
            );
            assert_ne!(recovery_code_hash(code), **code);
        }
        let unique: std::collections::HashSet<_> = codes.iter().map(|c| &**c).collect();
        assert_eq!(unique.len(), codes.len());
    }

    #[test]
    fn rate_limiter_locks_after_max_failures() {
        let mut limiter = LoginRateLimiter::default();
        let keys = ["ip:1.2.3.4", "email:admin@example.com"];
        for _ in 0..MAX_FAILURES - 1 {
            assert!(!limiter.record_failure(&keys));
            assert!(limiter.locked_for(&keys).is_none());
        }
        assert!(limiter.record_failure(&keys));
        let locked = limiter.locked_for(&keys).expect("má být zamčeno");
        assert!(locked <= LOCK_DURATION);
        // Jiný e-mail ze stejné IP je zamčený taky (IP klíč).
        assert!(
            limiter
                .locked_for(&["ip:1.2.3.4", "email:jiny@example.com"])
                .is_some()
        );
        // Úspěch zámek maže.
        limiter.record_success(&keys);
        assert!(limiter.locked_for(&keys).is_none());
    }
    #[test]
    fn role_parse_and_invite_hash() {
        assert_eq!(AdminRole::parse("admin"), Some(AdminRole::Admin));
        assert_eq!(AdminRole::parse(" Moderator "), Some(AdminRole::Moderator));
        assert_eq!(AdminRole::parse("superuser"), None);
        assert!(AdminRole::Admin.is_admin());
        assert!(!AdminRole::Moderator.is_admin());
        assert_eq!(AdminRole::Admin.as_str(), "admin");
        let hash = invite_token_hash("tajny-token");
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, "tajny-token");
        assert_eq!(hash, invite_token_hash("tajny-token"));
        assert_ne!(hash, invite_token_hash("jiny-token"));
    }
}
