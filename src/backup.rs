//! Modul 24 · Zálohy.
//!
//! Náhrada za `src/lib/backupManager.js` originálu: ZIP archiv
//! adresáře `data/` (včetně `data/users.db`) + JSON metadata
//! `backup_<ISO>_<reason>.{zip,json}` v `backup_directory`,
//! rotace na `max_backups` nejnovějších a obnova z dashboardu.
//!
//! Odchylky (bezpečnost/konzistence, viz README):
//! - Originál balil i `user.db` z pracovního adresáře; tady je
//!   databáze uvnitř `data/`, takže se zálohuje s ní. Legacy
//!   `user.db` v archivu se při obnově zapíše jako
//!   `data/users.db`.
//! - Soubory `users.db-wal`/`-shm` se do archivu nedávají
//!   (před zálohou se dělá WAL checkpoint, viz volající).
//! - Obnova validuje názvy položek archivu (žádný path traversal,
//!   symlinky ani cesty mimo `data/`), před obnovou vytvoří
//!   zálohu `pre-restore` a původní `data/` přesune stranou,
//!   dokud obnova úspěšně neskončí (originál pre-restore kopii
//!   po obnově mazal).

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;

/// Limity obnovy proti zip bombám.
const MAX_EXTRACT_ENTRIES: usize = 100_000;
const MAX_EXTRACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupMetadata {
    pub name: String,
    #[serde(default)]
    pub timestamp: i64,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub compressed: bool,
    #[serde(default)]
    pub format: String,
    #[serde(default, deserialize_with = "deserialize_files")]
    pub files: Vec<String>,
}

/// Starší/ručně psaná metadata můžou mít `files` v jiném tvaru;
/// seznam záloh kvůli tomu nesmí zálohu přeskočit.
fn deserialize_files<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    })
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("záloha už běží")]
    InProgress,
    #[error("adresář dat {0} neexistuje, není co zálohovat")]
    NothingToBackup(PathBuf),
    #[error("neplatný název zálohy: {0:?}")]
    InvalidName(String),
    #[error("záloha {0} nenalezena")]
    NotFound(String),
    #[error("archiv obsahuje nepovolenou položku: {0}")]
    UnsafeEntry(String),
    #[error("archiv je příliš velký")]
    TooLarge,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub struct BackupManager {
    data_dir: PathBuf,
    backup_dir: PathBuf,
    max_backups: usize,
    interval_ms: u64,
    in_progress: AtomicBool,
    last_backup_ms: AtomicI64,
}

impl BackupManager {
    pub fn new(data_dir: PathBuf, backup_dir: PathBuf, max_backups: u32, interval_ms: u64) -> Self {
        Self {
            data_dir,
            backup_dir,
            // 0 by rotaci smazalo i právě vytvořenou zálohu.
            max_backups: (max_backups as usize).max(1),
            interval_ms,
            in_progress: AtomicBool::new(false),
            last_backup_ms: AtomicI64::new(0),
        }
    }

    pub fn backup_dir(&self) -> &Path {
        &self.backup_dir
    }

    pub fn interval_ms(&self) -> u64 {
        self.interval_ms
    }

    pub fn last_backup_ms(&self) -> Option<i64> {
        match self.last_backup_ms.load(Ordering::Relaxed) {
            0 => None,
            value => Some(value),
        }
    }

    /// Vytvoří zálohu a zrotuje staré. Volající má předem udělat
    /// WAL checkpoint databáze, aby `users.db` byla konzistentní.
    pub fn create_backup(&self, reason: &str) -> Result<BackupMetadata, BackupError> {
        self.create_backup_inner(reason, true)
    }

    fn create_backup_inner(
        &self,
        reason: &str,
        rotate: bool,
    ) -> Result<BackupMetadata, BackupError> {
        if self
            .in_progress
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(BackupError::InProgress);
        }
        let result = self.create_backup_locked(reason, rotate);
        self.in_progress.store(false, Ordering::SeqCst);
        result
    }

    fn create_backup_locked(
        &self,
        reason: &str,
        rotate: bool,
    ) -> Result<BackupMetadata, BackupError> {
        if !self.data_dir.is_dir() {
            return Err(BackupError::NothingToBackup(self.data_dir.clone()));
        }
        std::fs::create_dir_all(&self.backup_dir)?;

        let timestamp = now_ms();
        let reason = sanitize_reason(reason);
        let iso = crate::routes::common::iso8601_utc(timestamp / 1000)
            .replace(".000Z", &format!(".{:03}Z", timestamp.rem_euclid(1000)));
        let date_str = iso.replace([':', '.'], "-");
        let name = format!("backup_{date_str}_{reason}");
        let zip_path = self.backup_dir.join(format!("{name}.zip"));
        let tmp_path = self.backup_dir.join(format!("{name}.zip.tmp"));

        let write_result = (|| -> Result<u64, BackupError> {
            let file = File::create(&tmp_path)?;
            let mut zip = zip::ZipWriter::new(file);
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(9));
            add_directory(&mut zip, &self.data_dir, Path::new("data"), options)?;
            let file = zip.finish()?;
            Ok(file.metadata()?.len())
        })();
        let size = match write_result {
            Ok(size) => size,
            Err(err) => {
                std::fs::remove_file(&tmp_path).ok();
                return Err(err);
            }
        };
        std::fs::rename(&tmp_path, &zip_path)?;

        let metadata = BackupMetadata {
            name: name.clone(),
            timestamp,
            created: iso,
            reason,
            size,
            compressed: true,
            format: "zip".to_owned(),
            files: vec!["data/".to_owned()],
        };
        let metadata_path = self.backup_dir.join(format!("{name}.json"));
        std::fs::write(&metadata_path, serde_json::to_string_pretty(&metadata)?)?;
        self.last_backup_ms.store(timestamp, Ordering::Relaxed);
        metrics::gauge!("backup_last_success_timestamp_seconds").set(timestamp as f64 / 1000.0);
        tracing::info!(backup = %name, size, "záloha vytvořena");

        if rotate {
            self.rotate_backups()?;
        }
        Ok(metadata)
    }

    /// Metadata všech záloh, nejnovější první (jako originál).
    pub fn list_backups(&self) -> Vec<BackupMetadata> {
        let mut backups = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.backup_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json")
                    && let Ok(text) = std::fs::read_to_string(&path)
                    && let Ok(metadata) = serde_json::from_str::<BackupMetadata>(&text)
                {
                    backups.push(metadata);
                }
            }
        }
        backups.sort_by_key(|b| std::cmp::Reverse(b.timestamp));
        backups
    }

    pub fn delete_backup(&self, name: &str) -> Result<bool, BackupError> {
        validate_backup_name(name)?;
        let mut deleted = false;
        for extension in ["zip", "json"] {
            let path = self.backup_dir.join(format!("{name}.{extension}"));
            if path.exists() {
                std::fs::remove_file(&path)?;
                deleted = true;
            }
        }
        if deleted {
            tracing::info!(backup = %name, "záloha smazána");
        }
        Ok(deleted)
    }

    fn rotate_backups(&self) -> Result<(), BackupError> {
        let backups = self.list_backups();
        for old in backups.iter().skip(self.max_backups) {
            // Název z metadat nesmí uniknout z backup adresáře.
            if validate_backup_name(&old.name).is_ok() {
                self.delete_backup(&old.name)?;
                tracing::info!(backup = %old.name, "stará záloha smazána při rotaci");
            }
        }
        Ok(())
    }

    /// Obnoví zálohu do `data_dir`. Volající musí zajistit, že
    /// mezitím nikdo nepíše do dat/databáze (maintenance zámek)
    /// a po obnově znovu otevřít databázi.
    pub fn restore_backup(&self, name: &str) -> Result<(), BackupError> {
        validate_backup_name(name)?;
        let zip_path = self.backup_dir.join(format!("{name}.zip"));
        let metadata_path = self.backup_dir.join(format!("{name}.json"));
        if !zip_path.is_file() || !metadata_path.is_file() {
            return Err(BackupError::NotFound(name.to_owned()));
        }
        // Metadata musí být platná, jinak archivu nevěříme.
        let _: BackupMetadata = serde_json::from_str(&std::fs::read_to_string(&metadata_path)?)?;

        // Bezpečnostní záloha současného stavu; bez rotace, aby
        // rotace nesmazala právě obnovovanou zálohu.
        if self.data_dir.is_dir() {
            self.create_backup_inner("pre-restore", false)?;
        }

        let extract_dir = self
            .backup_dir
            .join(format!("temp_extract_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&extract_dir)?;
        let result = self.restore_extracted(&zip_path, &extract_dir);
        std::fs::remove_dir_all(&extract_dir).ok();
        result?;
        tracing::info!(backup = %name, "záloha obnovena");
        Ok(())
    }

    fn restore_extracted(&self, zip_path: &Path, extract_dir: &Path) -> Result<(), BackupError> {
        extract_safely(zip_path, extract_dir)?;
        let extracted_data = extract_dir.join("data");
        let legacy_db = extract_dir.join("user.db");
        if !extracted_data.is_dir() && !legacy_db.is_file() {
            return Err(BackupError::UnsafeEntry(
                "archiv neobsahuje data/ ani user.db".to_owned(),
            ));
        }

        // Původní data přesuneme stranou; při chybě je vrátíme.
        let aside = self
            .backup_dir
            .join(format!("pre_restore_data_{}", uuid::Uuid::new_v4()));
        let had_data = self.data_dir.exists();
        if had_data {
            move_dir(&self.data_dir, &aside)?;
        }
        let swap = (|| -> Result<(), BackupError> {
            if extracted_data.is_dir() {
                copy_dir(&extracted_data, &self.data_dir)?;
            } else {
                std::fs::create_dir_all(&self.data_dir)?;
            }
            if legacy_db.is_file() {
                std::fs::copy(&legacy_db, self.data_dir.join("users.db"))?;
            }
            // WAL/SHM ze staré databáze nesmí přepsat obnovenou.
            for suffix in ["users.db-wal", "users.db-shm"] {
                std::fs::remove_file(self.data_dir.join(suffix)).ok();
            }
            Ok(())
        })();
        match swap {
            Ok(()) => {
                if had_data {
                    std::fs::remove_dir_all(&aside).ok();
                }
                Ok(())
            }
            Err(err) => {
                std::fs::remove_dir_all(&self.data_dir).ok();
                if had_data {
                    move_dir(&aside, &self.data_dir).ok();
                }
                Err(err)
            }
        }
    }
}

/// Název zálohy smí být jen bezpečné jméno souboru bez cest.
pub fn validate_backup_name(name: &str) -> Result<(), BackupError> {
    let valid = !name.is_empty()
        && name.len() <= 128
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if valid {
        Ok(())
    } else {
        Err(BackupError::InvalidName(name.to_owned()))
    }
}

fn sanitize_reason(reason: &str) -> String {
    let cleaned: String = reason
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "manual".to_owned()
    } else {
        cleaned
    }
}

fn add_directory(
    zip: &mut zip::ZipWriter<File>,
    source: &Path,
    prefix: &Path,
    options: SimpleFileOptions,
) -> Result<(), BackupError> {
    let mut entries: Vec<_> = std::fs::read_dir(source)?.flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        // WAL/SHM patří ke živé databázi, do zálohy nepatří.
        if name == "users.db-wal" || name == "users.db-shm" {
            continue;
        }
        let archive_path = prefix.join(&name);
        let archive_name = archive_path.to_string_lossy().replace('\\', "/");
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            zip.add_directory(format!("{archive_name}/"), options)?;
            add_directory(zip, &path, &archive_path, options)?;
        } else if file_type.is_file() {
            zip.start_file(&archive_name, options)?;
            let mut file = File::open(&path)?;
            std::io::copy(&mut file, zip)?;
        }
        // Symlinky a speciální soubory se nezálohují.
    }
    Ok(())
}

/// Rozbalí archiv jen do `extract_dir` a jen položky `data/**`
/// a `user.db`; cokoli jiného (traversal, symlink, absolutní
/// cesta) celou obnovu odmítne.
fn extract_safely(zip_path: &Path, extract_dir: &Path) -> Result<(), BackupError> {
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive.len() > MAX_EXTRACT_ENTRIES {
        return Err(BackupError::TooLarge);
    }
    let mut total: u64 = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(BackupError::UnsafeEntry(entry_name(&entry)));
        };
        let mut components = enclosed.components();
        let allowed = match components.next() {
            Some(Component::Normal(first)) => first == "data" || enclosed == Path::new("user.db"),
            _ => false,
        };
        if !allowed {
            return Err(BackupError::UnsafeEntry(entry_name(&entry)));
        }
        // Symlink v archivu (unix mode) nikdy nevytváříme.
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 == 0o120000
        {
            return Err(BackupError::UnsafeEntry(entry_name(&entry)));
        }
        let target = extract_dir.join(&enclosed);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        total = total.saturating_add(entry.size());
        if total > MAX_EXTRACT_BYTES {
            return Err(BackupError::TooLarge);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&target)?;
        let copied = std::io::copy(&mut entry.by_ref().take(MAX_EXTRACT_BYTES), &mut out)?;
        if copied > MAX_EXTRACT_BYTES {
            return Err(BackupError::TooLarge);
        }
    }
    Ok(())
}

fn entry_name(entry: &zip::read::ZipFile<'_, File>) -> String {
    entry
        .name()
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_else(|_| "<neplatný název>".to_owned())
}

fn move_dir(source: &Path, target: &Path) -> Result<(), BackupError> {
    if std::fs::rename(source, target).is_ok() {
        return Ok(());
    }
    // Jiný filesystém apod.: kopie + smazání.
    copy_dir(source, target)?;
    std::fs::remove_dir_all(source)?;
    Ok(())
}

fn copy_dir(source: &Path, target: &Path) -> Result<(), BackupError> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)?.flatten() {
        let path = entry.path();
        let dest = target.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_dir(&path, &dest)?;
        } else if file_type.is_file() {
            std::fs::copy(&path, &dest)?;
        }
    }
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Lidsky čitelná velikost jako `formatBytes` originálu.
pub fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_owned();
    }
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let index = ((bytes as f64).log(1024.0).floor() as usize).min(UNITS.len() - 1);
    let value = bytes as f64 / 1024f64.powi(index as i32);
    format!("{} {}", (value * 100.0).round() / 100.0, UNITS[index])
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn fixture(max_backups: u32) -> (PathBuf, BackupManager) {
        let dir = std::env::temp_dir().join(format!("gsr-backup-{}", uuid::Uuid::new_v4()));
        let data = dir.join("data");
        std::fs::create_dir_all(data.join("111")).unwrap();
        std::fs::write(data.join("users.db"), b"db-v1").unwrap();
        std::fs::write(data.join("users.db-wal"), b"wal").unwrap();
        std::fs::write(data.join("111").join("111.land"), b"town-v1").unwrap();
        let manager = BackupManager::new(data, dir.join("backups"), max_backups, 3_600_000);
        (dir, manager)
    }

    #[test]
    fn create_list_restore_and_delete() {
        let (dir, manager) = fixture(10);
        let metadata = manager.create_backup("manual").unwrap();
        assert!(metadata.name.starts_with("backup_"));
        assert!(metadata.name.ends_with("_manual"));
        assert_eq!(metadata.files, ["data/"]);
        assert!(metadata.size > 0);
        assert_eq!(manager.list_backups().len(), 1);
        assert!(manager.last_backup_ms().is_some());

        // Změna dat a obnova vrátí původní obsah.
        std::fs::write(dir.join("data/users.db"), b"db-v2").unwrap();
        std::fs::write(dir.join("data/111/111.land"), b"town-v2").unwrap();
        manager.restore_backup(&metadata.name).unwrap();
        assert_eq!(std::fs::read(dir.join("data/users.db")).unwrap(), b"db-v1");
        assert_eq!(
            std::fs::read(dir.join("data/111/111.land")).unwrap(),
            b"town-v1"
        );
        // WAL se nezálohoval ani neobnovil.
        assert!(!dir.join("data/users.db-wal").exists());
        // Pre-restore záloha existuje vedle původní.
        assert_eq!(manager.list_backups().len(), 2);

        assert!(manager.delete_backup(&metadata.name).unwrap());
        assert!(!manager.delete_backup(&metadata.name).unwrap());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rotation_keeps_only_max_backups() {
        let (dir, manager) = fixture(2);
        for reason in ["one", "two", "three"] {
            manager.create_backup(reason).unwrap();
            // Rozlišitelné timestampy pro řazení.
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let backups = manager.list_backups();
        assert_eq!(backups.len(), 2);
        assert_eq!(backups[0].reason, "three");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn restore_rejects_traversal_and_unsafe_archive() {
        let (dir, manager) = fixture(10);
        assert!(matches!(
            manager.restore_backup("../evil"),
            Err(BackupError::InvalidName(_))
        ));
        assert!(matches!(
            manager.delete_backup("a/b"),
            Err(BackupError::InvalidName(_))
        ));
        assert!(matches!(
            manager.restore_backup("backup_missing"),
            Err(BackupError::NotFound(_))
        ));

        // Archiv s položkou mimo data/ musí být odmítnutý celý.
        let backup_dir = dir.join("backups");
        std::fs::create_dir_all(&backup_dir).unwrap();
        let file = File::create(backup_dir.join("backup_evil.zip")).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("../evil.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"evil").unwrap();
        zip.finish().unwrap();
        let metadata = BackupMetadata {
            name: "backup_evil".to_owned(),
            timestamp: 1,
            created: "2026-01-01T00:00:00.000Z".to_owned(),
            reason: "manual".to_owned(),
            size: 1,
            compressed: true,
            format: "zip".to_owned(),
            files: vec!["data/".to_owned()],
        };
        std::fs::write(
            backup_dir.join("backup_evil.json"),
            serde_json::to_string(&metadata).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            manager.restore_backup("backup_evil"),
            Err(BackupError::UnsafeEntry(_))
        ));
        assert!(!dir.join("evil.txt").exists());
        // Původní data zůstala nedotčená.
        assert_eq!(std::fs::read(dir.join("data/users.db")).unwrap(), b"db-v1");
        std::fs::remove_dir_all(dir).ok();
    }
}
