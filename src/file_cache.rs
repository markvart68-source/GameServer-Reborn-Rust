//! Modul 25 (část) · Cache JSON souborů.
//!
//! Náhrada za `src/lib/fileCache.js` originálu (TTL + LRU,
//! výchozí TTL 0 = bez expirace, max 1000 položek). Místo
//! `fs.watch` invalidace se při každém čtení porovná mtime
//! a velikost souboru – jednodušší a bez watcherů, chování
//! pro úpravy konfigurací za běhu je stejné.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

struct Entry {
    value: Arc<Value>,
    modified: Option<SystemTime>,
    len: u64,
    expires_at: Option<Instant>,
    last_used: u64,
}

pub struct JsonCache {
    entries: Mutex<HashMap<PathBuf, Entry>>,
    ttl: Duration,
    max_entries: usize,
    sequence: Mutex<u64>,
}

impl Default for JsonCache {
    fn default() -> Self {
        Self::new(Duration::ZERO, 1000)
    }
}

impl JsonCache {
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
            max_entries: max_entries.max(1),
            sequence: Mutex::new(0),
        }
    }

    fn next_sequence(&self) -> u64 {
        let mut sequence = self.sequence.lock().expect("cache mutex je otrávený");
        *sequence += 1;
        *sequence
    }

    /// Vrátí naparsovaný JSON; při zásahu cache se soubor znovu
    /// nečte, dokud se nezmění mtime/velikost nebo nevyprší TTL.
    pub fn get_json(&self, path: &Path) -> Result<Arc<Value>, String> {
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let metadata = std::fs::metadata(path).map_err(|err| err.to_string())?;
        let modified = metadata.modified().ok();
        let len = metadata.len();

        {
            let mut entries = self.entries.lock().expect("cache mutex je otrávený");
            if let Some(entry) = entries.get_mut(&key) {
                let fresh = entry.modified == modified
                    && entry.len == len
                    && entry.expires_at.is_none_or(|at| at > Instant::now());
                if fresh {
                    entry.last_used = self.next_sequence();
                    metrics::counter!("file_cache_hits_total").increment(1);
                    return Ok(Arc::clone(&entry.value));
                }
                entries.remove(&key);
            }
        }

        metrics::counter!("file_cache_misses_total").increment(1);
        let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
        let value: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let value = Arc::new(value);
        let entry = Entry {
            value: Arc::clone(&value),
            modified,
            len,
            expires_at: (!self.ttl.is_zero()).then(|| Instant::now() + self.ttl),
            last_used: self.next_sequence(),
        };
        let mut entries = self.entries.lock().expect("cache mutex je otrávený");
        entries.insert(key, entry);
        while entries.len() > self.max_entries {
            let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            entries.remove(&oldest);
        }
        metrics::gauge!("file_cache_entries").set(entries.len() as f64);
        Ok(value)
    }

    pub fn clear(&self, path: Option<&Path>) {
        let mut entries = self.entries.lock().expect("cache mutex je otrávený");
        match path {
            Some(path) => {
                let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
                entries.remove(&key);
            }
            None => entries.clear(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.lock().expect("cache mutex je otrávený").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_miss_invalidation_and_lru() {
        let dir = std::env::temp_dir().join(format!("gsr-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.json");
        std::fs::write(&path, r#"{"v":1}"#).unwrap();

        let cache = JsonCache::new(Duration::ZERO, 2);
        assert_eq!(cache.get_json(&path).unwrap()["v"], 1);
        // Stejný obsah bez změny souboru = zásah (stejná Arc).
        let first = cache.get_json(&path).unwrap();
        let second = cache.get_json(&path).unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        // Změna souboru (jiná velikost) cache invaliduje.
        std::fs::write(&path, r#"{"v":2222}"#).unwrap();
        assert_eq!(cache.get_json(&path).unwrap()["v"], 2222);

        // LRU: třetí soubor vytlačí nejméně používaný.
        let b = dir.join("b.json");
        let c = dir.join("c.json");
        std::fs::write(&b, "{}").unwrap();
        std::fs::write(&c, "{}").unwrap();
        cache.get_json(&b).unwrap();
        cache.get_json(&path).unwrap(); // a je znovu nejnovější
        cache.get_json(&c).unwrap();
        assert_eq!(cache.len(), 2);

        cache.clear(Some(&path));
        assert_eq!(cache.len(), 1);
        cache.clear(None);
        assert!(cache.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
