//! Avatary hráčů.
//!
//! Hráč si avatar nahraje v user dashboardu; ukládá se do
//! `data/<mayhemId>/avatar.<ext>`, takže ho zálohy dat vezmou
//! automaticky. Servíruje ho `GET /avatar/<mayhemId>`
//! (viz [`crate::routes::avatar`]); hernímu klientovi se adresa
//! avatar služby přepisuje na tento server v directions
//! (`avatars.url`) a ClientConfig (`OriginAvatarsUrl`), místo
//! původního EA Origin (`m.avatar.dm.origin.com`), kde naši
//! hráči neexistují. Vypnout jde přes `avatars_enabled = false`
//! v konfiguraci – pak se adresy nechají původní a endpoint
//! vrací 404.
//!
//! Přesný formát cesty, jakou herní klient avatar vyžádá,
//! zatím neznáme (ověří se až při reálném testu s klientem);
//! catch-all routa pod `/avatar/` proto každou takovou cestu
//! zaloguje a pokusí se z ní vytáhnout ID hráče.

use std::path::{Path, PathBuf};

/// Max. velikost nahraného avataru (1 MiB).
pub const MAX_AVATAR_BYTES: usize = 1_048_576;

/// Podporované formáty avataru (podle magic bytes, ne přípony).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarKind {
    Png,
    Jpeg,
    WebP,
}

impl AvatarKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::WebP => "image/webp",
        }
    }

    const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::WebP];
}

/// Rozpozná formát obrázku podle magic bytes. Přípona ani
/// deklarovaný Content-Type se nekontrolují – rozhoduje obsah,
/// takže přejmenovaný neobrázek neprojde.
pub fn detect_kind(bytes: &[u8]) -> Option<AvatarKind> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(AvatarKind::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(AvatarKind::Jpeg)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(AvatarKind::WebP)
    } else {
        None
    }
}

/// MayhemId smí do cesty na disku, jen když je bezpečné
/// (žádné `..`, lomítka apod.).
pub fn safe_mayhem_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn avatar_file(data_directory: &Path, mayhem_id: &str, kind: AvatarKind) -> PathBuf {
    data_directory
        .join(mayhem_id)
        .join(format!("avatar.{}", kind.extension()))
}

/// Existující avatar hráče na disku, pokud nějaký má.
pub fn existing_avatar(data_directory: &Path, mayhem_id: &str) -> Option<(PathBuf, AvatarKind)> {
    if !safe_mayhem_id(mayhem_id) {
        return None;
    }
    AvatarKind::ALL.into_iter().find_map(|kind| {
        let path = avatar_file(data_directory, mayhem_id, kind);
        path.is_file().then_some((path, kind))
    })
}

pub fn has_avatar(data_directory: &Path, mayhem_id: &str) -> bool {
    existing_avatar(data_directory, mayhem_id).is_some()
}

#[derive(Debug, thiserror::Error)]
pub enum AvatarError {
    #[error("avatar je prázdný")]
    Empty,
    #[error("avatar je větší než {MAX_AVATAR_BYTES} bajtů")]
    TooLarge,
    #[error("nepodporovaný formát avataru (jen PNG, JPEG nebo WebP)")]
    UnsupportedFormat,
    #[error("neplatné MayhemId")]
    InvalidId,
    #[error("uložení avataru selhalo: {0}")]
    Io(#[from] std::io::Error),
}

/// Ověří a uloží avatar hráče. Předchozí avatar (i v jiném
/// formátu) se nahradí; zápis jde přes dočasný soubor, aby
/// přerušený upload nenechal poškozený obrázek.
pub fn store_avatar(
    data_directory: &Path,
    mayhem_id: &str,
    bytes: &[u8],
) -> Result<AvatarKind, AvatarError> {
    if !safe_mayhem_id(mayhem_id) {
        return Err(AvatarError::InvalidId);
    }
    if bytes.is_empty() {
        return Err(AvatarError::Empty);
    }
    if bytes.len() > MAX_AVATAR_BYTES {
        return Err(AvatarError::TooLarge);
    }
    let kind = detect_kind(bytes).ok_or(AvatarError::UnsupportedFormat)?;
    let dir = data_directory.join(mayhem_id);
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join("avatar.upload.tmp");
    std::fs::write(&tmp, bytes)?;
    let target = avatar_file(data_directory, mayhem_id, kind);
    if let Err(err) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    // Starý avatar v jiném formátu by jinak zůstal a mohl
    // se servírovat místo nového.
    for other in AvatarKind::ALL {
        if other != kind {
            let _ = std::fs::remove_file(avatar_file(data_directory, mayhem_id, other));
        }
    }
    Ok(kind)
}

/// Smaže avatar hráče (všechny formáty). Vrací, jestli nějaký
/// existoval.
pub fn delete_avatar(data_directory: &Path, mayhem_id: &str) -> bool {
    if !safe_mayhem_id(mayhem_id) {
        return false;
    }
    let mut removed = false;
    for kind in AvatarKind::ALL {
        if std::fs::remove_file(avatar_file(data_directory, mayhem_id, kind)).is_ok() {
            removed = true;
        }
    }
    removed
}

/// Výchozí avatar pro hráče bez vlastního obrázku: SVG
/// s počátečním písmenem jména na barevném pozadí (barva
/// deterministicky podle jména). Hra i dashboard tak nikdy
/// neukážou rozbitý obrázek.
pub fn default_avatar_svg(username: Option<&str>) -> String {
    let name = username.unwrap_or("").trim();
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_owned());
    // Jednoduchý stabilní hash jména pro výběr barvy.
    let mut hash: u32 = 5381;
    for byte in name.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(u32::from(byte));
    }
    const COLORS: [&str; 8] = [
        "#2e7d32", "#1565c0", "#6a1b9a", "#ad1457", "#ef6c00", "#00838f", "#4e342e", "#37474f",
    ];
    let color = COLORS[(hash as usize) % COLORS.len()];
    let initial = initial
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"256\" height=\"256\" viewBox=\"0 0 256 256\">\
         <rect width=\"256\" height=\"256\" fill=\"{color}\"/>\
         <text x=\"128\" y=\"128\" font-family=\"system-ui, sans-serif\" font-size=\"128\" font-weight=\"700\" \
         fill=\"#ffffff\" text-anchor=\"middle\" dominant-baseline=\"central\">{initial}</text></svg>"
    )
}

/// Kandidáti na ID hráče z cesty/query požadavku herního
/// klienta: souvislé číselné řady, nejdelší první (MayhemId
/// má 16 číslic, UserId 13; rozměry typu `128x128` jsou
/// krátké a skončí vzadu). Řady kratší než 6 číslic se
/// ignorují. Volající kandidáty ověří proti databázi.
pub fn id_candidates(text: &str) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in text.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else {
            if current.len() >= 6 && !candidates.contains(&current) {
                candidates.push(current.clone());
            }
            current.clear();
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.len()));
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest-of-png";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0rest-of-jpeg";
    const WEBP: &[u8] = b"RIFF\x10\x00\x00\x00WEBPrest";

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-avatar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detect_kind_by_magic_bytes() {
        assert_eq!(detect_kind(PNG), Some(AvatarKind::Png));
        assert_eq!(detect_kind(JPEG), Some(AvatarKind::Jpeg));
        assert_eq!(detect_kind(WEBP), Some(AvatarKind::WebP));
        // Přejmenovaný text / GIF / prázdno neprojde.
        assert_eq!(detect_kind(b"GIF89a...."), None);
        assert_eq!(detect_kind(b"not an image"), None);
        assert_eq!(detect_kind(b""), None);
        assert_eq!(detect_kind(b"RIFF\x10\x00\x00\x00WAVE"), None);
    }

    #[test]
    fn store_replace_and_delete_avatar() {
        let dir = temp_dir();
        assert!(!has_avatar(&dir, "111"));
        assert_eq!(store_avatar(&dir, "111", PNG).unwrap(), AvatarKind::Png);
        assert!(has_avatar(&dir, "111"));
        let (path, kind) = existing_avatar(&dir, "111").unwrap();
        assert_eq!(kind, AvatarKind::Png);
        assert_eq!(std::fs::read(&path).unwrap(), PNG);

        // Nový formát nahradí starý soubor, nezůstanou oba.
        assert_eq!(store_avatar(&dir, "111", JPEG).unwrap(), AvatarKind::Jpeg);
        assert!(!dir.join("111/avatar.png").exists());
        assert!(dir.join("111/avatar.jpg").exists());

        assert!(delete_avatar(&dir, "111"));
        assert!(!has_avatar(&dir, "111"));
        assert!(!delete_avatar(&dir, "111"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn store_avatar_validates_size_format_and_id() {
        let dir = temp_dir();
        assert!(matches!(
            store_avatar(&dir, "111", b""),
            Err(AvatarError::Empty)
        ));
        let big = vec![0u8; MAX_AVATAR_BYTES + 1];
        assert!(matches!(
            store_avatar(&dir, "111", &big),
            Err(AvatarError::TooLarge)
        ));
        assert!(matches!(
            store_avatar(&dir, "111", b"plain text"),
            Err(AvatarError::UnsupportedFormat)
        ));
        assert!(matches!(
            store_avatar(&dir, "../evil", PNG),
            Err(AvatarError::InvalidId)
        ));
        assert!(!has_avatar(&dir, "111"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn default_avatar_svg_has_initial() {
        let svg = default_avatar_svg(Some("homer"));
        assert!(svg.contains(">H<"), "{svg}");
        assert!(svg.starts_with("<svg"));
        // Bez jména otazník, HTML znaky se escapují.
        assert!(default_avatar_svg(None).contains(">?</text>"));
        assert!(default_avatar_svg(Some("<script>")).contains("&lt;"));
        // Stejné jméno = stejná barva.
        assert_eq!(
            default_avatar_svg(Some("Bart")),
            default_avatar_svg(Some("Bart"))
        );
    }

    #[test]
    fn id_candidates_prefers_longest_digit_run() {
        let candidates = id_candidates("/avatar/128x128/3042000000000001.png?size=64");
        assert_eq!(candidates, vec!["3042000000000001".to_owned()]);
        let candidates = id_candidates("/1000000000001/persona/3042000000000002");
        assert_eq!(
            candidates,
            vec!["3042000000000002".to_owned(), "1000000000001".to_owned()]
        );
        assert!(id_candidates("/avatar/default.png").is_empty());
    }
}
