//! LRU cache měst (town/land souborů) v paměti.
//!
//! Disk zůstává jediným zdrojem pravdy: cache je jen čtecí
//! zrychlení pro opakované načítání města (GET protoland,
//! friendData, žebříček, export, inspectLand). Zápisy jdou
//! vždy nejdřív na disk a teprve po úspěchu se cache
//! aktualizuje (write-through), takže pád serveru nikdy
//! neztratí město, které by bylo jen v paměti. Zálohy
//! i kontrola integrity čtou dál přímo z disku.
//!
//! Konzistence: každá položka si pamatuje cestu, mtime
//! a velikost souboru. Při čtení se soubor statne a při
//! neshodě (ruční editace na disku, import mimo server,
//! obnova zálohy) se položka zahodí a přečte znovu.
//! Po obnově zálohy se navíc celá cache vyčistí.
//!
//! Limit je v MiB (`town_cache_mb`, výchozí 64, 0 = vypnuto).
//! Evikce je LRU podle posledního použití; město větší než
//! celý limit se necachuje.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

struct Entry {
    path: PathBuf,
    bytes: Arc<[u8]>,
    modified: Option<SystemTime>,
    len: u64,
    last_used: u64,
}

struct Inner {
    entries: HashMap<String, Entry>,
    total_bytes: u64,
    sequence: u64,
}

pub struct TownCache {
    inner: Mutex<Inner>,
    max_bytes: u64,
}

impl TownCache {
    /// `max_mb` v MiB; 0 cache úplně vypne (čtení i zápisy
    /// pak jdou vždy na disk jako dřív).
    pub fn new(max_mb: u64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                total_bytes: 0,
                sequence: 0,
            }),
            max_bytes: max_mb.saturating_mul(1024 * 1024),
        }
    }

    pub fn enabled(&self) -> bool {
        self.max_bytes > 0
    }

    /// Přečte město hráče: při zásahu cache bez čtení souboru
    /// (jen stat kvůli mtime/velikosti), jinak z disku
    /// a výsledek uloží. Chyba čtení z disku se propaguje
    /// a případná stará položka se zahodí.
    pub fn read(&self, mayhem_id: &str, path: &Path) -> std::io::Result<Arc<[u8]>> {
        if !self.enabled() {
            return std::fs::read(path).map(Arc::from);
        }
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(err) => {
                self.invalidate(mayhem_id);
                return Err(err);
            }
        };
        let modified = metadata.modified().ok();
        let len = metadata.len();
        {
            let mut inner = self.lock();
            inner.sequence += 1;
            let sequence = inner.sequence;
            if let Some(entry) = inner.entries.get_mut(mayhem_id) {
                if entry.path == path && entry.modified == modified && entry.len == len {
                    entry.last_used = sequence;
                    metrics::counter!("town_cache_hits_total").increment(1);
                    return Ok(Arc::clone(&entry.bytes));
                }
                // Soubor se změnil mimo cache (ruční editace,
                // jiná cesta) – položka je zastaralá.
                Self::remove(&mut inner, mayhem_id);
            }
        }
        metrics::counter!("town_cache_misses_total").increment(1);
        let bytes: Arc<[u8]> = Arc::from(std::fs::read(path)?);
        // Ulož jen když se soubor během čtení nezměnil, jinak
        // by mtime/velikost neseděly k přečteným bajtům.
        if let Ok(after) = std::fs::metadata(path)
            && after.modified().ok() == modified
            && after.len() == len
            && bytes.len() as u64 == len
        {
            self.store_inner(mayhem_id, path, Arc::clone(&bytes), modified, len);
        }
        Ok(bytes)
    }

    /// Write-through po úspěšném zápisu města na disk:
    /// cache drží přesně zapsané bajty, další čtení nemusí
    /// na disk. Když stat po zápisu selže, položka se radši
    /// zahodí (příští čtení si ji načte čerstvou).
    pub fn store(&self, mayhem_id: &str, path: &Path, bytes: &[u8]) {
        if !self.enabled() {
            return;
        }
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.len() == bytes.len() as u64 => {
                self.store_inner(
                    mayhem_id,
                    path,
                    Arc::from(bytes),
                    metadata.modified().ok(),
                    metadata.len(),
                );
            }
            _ => self.invalidate(mayhem_id),
        }
    }

    fn store_inner(
        &self,
        mayhem_id: &str,
        path: &Path,
        bytes: Arc<[u8]>,
        modified: Option<SystemTime>,
        len: u64,
    ) {
        if len > self.max_bytes {
            // Město větší než celý limit se necachuje.
            self.invalidate(mayhem_id);
            return;
        }
        let mut inner = self.lock();
        Self::remove(&mut inner, mayhem_id);
        inner.sequence += 1;
        let last_used = inner.sequence;
        inner.total_bytes += len;
        inner.entries.insert(
            mayhem_id.to_owned(),
            Entry {
                path: path.to_owned(),
                bytes,
                modified,
                len,
                last_used,
            },
        );
        // LRU evikce, dokud se nevejdeme do limitu. Právě
        // vložená položka je nejnovější, takže se sama
        // nevyhodí (a sama o sobě se do limitu vejde).
        while inner.total_bytes > self.max_bytes {
            let Some(oldest) = inner
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            Self::remove(&mut inner, &oldest);
        }
        Self::record_gauges(&inner);
    }

    /// Zahodí město hráče (smazání účtu/města, inicializace
    /// nového hráče, nejistý stav po zápisu).
    pub fn invalidate(&self, mayhem_id: &str) {
        if !self.enabled() {
            return;
        }
        let mut inner = self.lock();
        Self::remove(&mut inner, mayhem_id);
        Self::record_gauges(&inner);
    }

    /// Vyčistí celou cache (po obnově zálohy se mohlo
    /// změnit cokoli).
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.total_bytes = 0;
        Self::record_gauges(&inner);
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("town cache mutex je otrávený")
    }

    fn remove(inner: &mut Inner, mayhem_id: &str) {
        if let Some(entry) = inner.entries.remove(mayhem_id) {
            inner.total_bytes = inner.total_bytes.saturating_sub(entry.len);
        }
    }

    fn record_gauges(inner: &Inner) {
        metrics::gauge!("town_cache_entries").set(inner.entries.len() as f64);
        metrics::gauge!("town_cache_bytes").set(inner.total_bytes as f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-town-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hit_after_first_read_and_manual_edit_is_seen() {
        let dir = temp_dir();
        let path = dir.join("111.land");
        std::fs::write(&path, b"town-v1").unwrap();
        let cache = TownCache::new(1);

        let first = cache.read("111", &path).unwrap();
        let second = cache.read("111", &path).unwrap();
        assert_eq!(&*first, b"town-v1");
        // Druhé čtení je zásah cache (stejná Arc, bez čtení disku).
        assert!(Arc::ptr_eq(&first, &second));

        // Ruční editace souboru (jiná velikost) se projeví.
        std::fs::write(&path, b"town-v2-delsi").unwrap();
        assert_eq!(&*cache.read("111", &path).unwrap(), b"town-v2-delsi");

        // Smazání souboru: chyba a položka pryč.
        std::fs::remove_file(&path).unwrap();
        assert!(cache.read("111", &path).is_err());
        assert!(cache.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn write_through_store_and_invalidate() {
        let dir = temp_dir();
        let path = dir.join("111.land");
        std::fs::write(&path, b"stare").unwrap();
        let cache = TownCache::new(1);
        assert_eq!(&*cache.read("111", &path).unwrap(), b"stare");

        // Zápis na disk + store = další čtení vidí nová data z cache.
        std::fs::write(&path, b"nove-mesto").unwrap();
        cache.store("111", &path, b"nove-mesto");
        let hit = cache.read("111", &path).unwrap();
        assert_eq!(&*hit, b"nove-mesto");
        assert!(Arc::ptr_eq(&hit, &cache.read("111", &path).unwrap()));

        cache.invalidate("111");
        assert!(cache.is_empty());
        // Po invalidaci se čte znovu z disku.
        assert_eq!(&*cache.read("111", &path).unwrap(), b"nove-mesto");
        cache.clear();
        assert!(cache.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn lru_eviction_by_size_limit() {
        let dir = temp_dir();
        // Limit 1 MiB; města po 600 KiB se vejdou jen jedno.
        let cache = TownCache::new(1);
        let big = vec![7u8; 600 * 1024];
        for id in ["111", "222", "333"] {
            let path = dir.join(format!("{id}.land"));
            std::fs::write(&path, &big).unwrap();
            cache.read(id, &path).unwrap();
        }
        assert_eq!(cache.len(), 1);
        // Poslední načtené zůstává, starší byla vytlačena.
        let path333 = dir.join("333.land");
        let hit = cache.read("333", &path333).unwrap();
        assert!(Arc::ptr_eq(&hit, &cache.read("333", &path333).unwrap()));

        // Město větší než celý limit se necachuje, ale čte se.
        let huge_path = dir.join("999.land");
        std::fs::write(&huge_path, vec![9u8; 2 * 1024 * 1024]).unwrap();
        assert_eq!(
            cache.read("999", &huge_path).unwrap().len(),
            2 * 1024 * 1024
        );
        assert_eq!(cache.len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn disabled_cache_reads_from_disk() {
        let dir = temp_dir();
        let path = dir.join("111.land");
        std::fs::write(&path, b"v1").unwrap();
        let cache = TownCache::new(0);
        assert!(!cache.enabled());
        assert_eq!(&*cache.read("111", &path).unwrap(), b"v1");
        std::fs::write(&path, b"v2").unwrap();
        cache.store("111", &path, b"v2");
        assert_eq!(&*cache.read("111", &path).unwrap(), b"v2");
        assert!(cache.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
