//! Kontrola integrity při startu: databáze + town soubory.
//!
//! Po startu (na pozadí, neblokuje listening) ověří:
//! * SQLite databázi přes `PRAGMA integrity_check` (důkladná
//!   kontrola; běží na samostatném read-only spojení, takže
//!   nedrží zámek hlavní databáze a neblokuje provoz),
//! * všechny `data/<mayhemId>/*.land` soubory – každý se zkusí
//!   dekódovat jako protobuf `LandMessage`.
//!
//! Výsledek jde do logu/konzole: vše v pořádku = info (zeleně),
//! poškozené město = warn (žlutě), problém databáze = error
//! (červeně). Nic se nemaže ani automaticky neopravuje a server
//! kvůli nálezu nespadne – je to jen hlášení pro provozovatele.
//! Vypnout jde volbou `integrity_check_on_start = false`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use prost::Message;

use crate::db::Database;
use crate::proto::data::LandMessage;

/// Kolik poškozených měst se vypíše jednotlivě; zbytek shrne
/// souhrnný řádek, aby log nezaplavily tisíce řádků.
const MAX_LOGGED_CORRUPT: usize = 20;

#[derive(Debug, Default, PartialEq)]
pub struct IntegrityReport {
    /// Řádky z `PRAGMA integrity_check`; `["ok"]` = v pořádku.
    /// Prázdné = kontrola databáze selhala (viz `db_error`).
    pub db_messages: Vec<String>,
    pub db_error: Option<String>,
    pub towns_ok: usize,
    /// Prázdné .land soubory (nový hráč bez města) – nejsou chyba.
    pub towns_empty: usize,
    /// (cesta, chyba dekódování/čtení) pro poškozená města.
    pub towns_corrupt: Vec<(PathBuf, String)>,
}

impl IntegrityReport {
    pub fn db_ok(&self) -> bool {
        self.db_error.is_none()
            && self.db_messages.len() == 1
            && self.db_messages[0].eq_ignore_ascii_case("ok")
    }

    pub fn all_ok(&self) -> bool {
        self.db_ok() && self.towns_corrupt.is_empty()
    }
}

/// Provede kontrolu synchronně (volat přes `spawn_blocking`).
pub fn check(db: &Database, data_directory: &Path) -> IntegrityReport {
    let mut report = IntegrityReport::default();
    match db.integrity_check() {
        Ok(messages) => report.db_messages = messages,
        Err(err) => report.db_error = Some(err.to_string()),
    }
    check_towns(data_directory, &mut report);
    report
}

fn check_towns(data_directory: &Path, report: &mut IntegrityReport) {
    let Ok(entries) = std::fs::read_dir(data_directory) else {
        // Datový adresář zatím neexistuje (první start) – žádná města.
        return;
    };
    let mut player_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    player_dirs.sort();
    for dir in player_dirs {
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut lands: Vec<PathBuf> = files
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "land"))
            .collect();
        lands.sort();
        for path in lands {
            match std::fs::read(&path) {
                Ok(bytes) if bytes.is_empty() => report.towns_empty += 1,
                Ok(bytes) => match LandMessage::decode(bytes.as_slice()) {
                    Ok(_) => report.towns_ok += 1,
                    Err(err) => report.towns_corrupt.push((path, err.to_string())),
                },
                Err(err) => report.towns_corrupt.push((path, err.to_string())),
            }
        }
    }
}

/// Vypíše výsledek do logu (barevná konzole podle úrovně).
pub fn log_report(report: &IntegrityReport) {
    if let Some(err) = &report.db_error {
        tracing::error!(%err, "kontrola integrity: databázi nelze zkontrolovat");
    } else if report.db_ok() {
        tracing::info!("kontrola integrity: databáze OK");
    } else {
        for message in report.db_messages.iter().take(MAX_LOGGED_CORRUPT) {
            tracing::error!(problem = %message, "kontrola integrity: poškozená databáze");
        }
        if report.db_messages.len() > MAX_LOGGED_CORRUPT {
            tracing::error!(
                problems = report.db_messages.len(),
                "kontrola integrity: databáze má další problémy (viz PRAGMA integrity_check)"
            );
        }
    }
    for (path, err) in report.towns_corrupt.iter().take(MAX_LOGGED_CORRUPT) {
        tracing::warn!(
            path = %path.display(),
            %err,
            "kontrola integrity: poškozené město (nelze parsovat)"
        );
    }
    if report.towns_corrupt.is_empty() {
        tracing::info!(
            towns_ok = report.towns_ok,
            towns_empty = report.towns_empty,
            "kontrola integrity: města OK"
        );
    } else {
        tracing::warn!(
            towns_ok = report.towns_ok,
            towns_corrupt = report.towns_corrupt.len(),
            towns_empty = report.towns_empty,
            "kontrola integrity: některá města jsou poškozená, server běží dál; \
             obnov je ze zálohy nebo smaž poškozený .land soubor"
        );
    }
}

/// Spustí kontrolu na pozadí po startu; listening neblokuje.
pub fn spawn(db: Arc<Database>, data_directory: PathBuf, enabled: bool) {
    if !enabled {
        tracing::info!("kontrola integrity při startu je vypnutá (integrity_check_on_start)");
        return;
    }
    tokio::task::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let report = check(&db, &data_directory);
        log_report(&report);
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "kontrola integrity dokončena"
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-integrity-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_town(data: &Path, mayhem_id: &str, bytes: &[u8]) {
        let dir = data.join(mayhem_id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{mayhem_id}.land")), bytes).unwrap();
    }

    #[test]
    fn healthy_db_and_towns_pass() {
        let data = temp_dir();
        // Platný LandMessage (prázdná zpráva zakódovaná s polem id).
        let land = LandMessage {
            id: Some("3042000000000001".to_owned()),
            ..Default::default()
        };
        write_town(&data, "3042000000000001", &land.encode_to_vec());
        // Prázdný soubor = nový hráč, není chyba.
        write_town(&data, "3042000000000002", &[]);
        let db = Database::open_in_memory().unwrap();
        let report = check(&db, &data);
        assert!(report.db_ok(), "{report:?}");
        assert_eq!(report.towns_ok, 1);
        assert_eq!(report.towns_empty, 1);
        assert!(report.all_ok(), "{report:?}");
        std::fs::remove_dir_all(&data).ok();
    }

    #[test]
    fn corrupt_town_is_reported_not_fatal() {
        let data = temp_dir();
        write_town(&data, "3042000000000001", &[0xff, 0xff, 0xff, 0x7f, 0x01]);
        let db = Database::open_in_memory().unwrap();
        let report = check(&db, &data);
        assert!(report.db_ok(), "{report:?}");
        assert_eq!(report.towns_ok, 0);
        assert_eq!(report.towns_corrupt.len(), 1);
        assert!(!report.all_ok());
        std::fs::remove_dir_all(&data).ok();
    }

    #[test]
    fn missing_data_dir_is_ok() {
        let db = Database::open_in_memory().unwrap();
        let report = check(&db, Path::new("/nonexistent-gsr-integrity"));
        assert!(report.all_ok(), "{report:?}");
        assert_eq!(report.towns_ok, 0);
    }
}
