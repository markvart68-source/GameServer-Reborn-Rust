//! Logování do `latest.log` s rotací (provozní část Fáze 5).
//!
//! Originál appendoval každou pino hlášku do `latest.log`
//! v pracovním adresáři a při startu soubor mazal; dashboard
//! z něj čte/streamuje logy. Tady tracing zapisuje do konzole
//! i do souboru (bez ANSI barev). Při startu se neprázdný
//! `latest.log` přesune na `latest.log.1` místo smazání a při
//! překročení `GSR_LOG_MAX_BYTES` (výchozí 10 MiB) rotuje na
//! `.1` … `.N` (`GSR_LOG_KEEP`, výchozí 5). Cestu mění
//! `GSR_LOG_FILE` (prázdná hodnota zápis do souboru vypne);
//! stejnou proměnnou čte i dashboard API.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

pub const DEFAULT_LOG_FILE: &str = "latest.log";
const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
const DEFAULT_KEEP: usize = 5;

/// Cesta k log souboru podle `GSR_LOG_FILE` (dashboard ji
/// používá pro čtení, aby obě strany četly/psaly totéž).
pub fn log_file_path() -> PathBuf {
    std::env::var("GSR_LOG_FILE")
        .unwrap_or_else(|_| DEFAULT_LOG_FILE.to_owned())
        .into()
}

#[derive(Clone)]
pub struct RotatingFileWriter {
    inner: Arc<Mutex<WriterInner>>,
}

struct WriterInner {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
}

impl RotatingFileWriter {
    pub fn new(path: PathBuf, max_bytes: u64, keep: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WriterInner {
                path,
                max_bytes: max_bytes.max(1024),
                keep: keep.max(1),
            })),
        }
    }

    fn write_line(&self, buf: &[u8]) -> std::io::Result<usize> {
        let inner = self.inner.lock().expect("log mutex je otrávený");
        let size = std::fs::metadata(&inner.path).map(|m| m.len()).unwrap_or(0);
        if size > 0 && size + buf.len() as u64 > inner.max_bytes {
            rotate(&inner.path, inner.keep);
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&inner.path)?;
        file.write_all(buf)?;
        Ok(buf.len())
    }
}

impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.write_line(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for RotatingFileWriter {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// `latest.log` → `.1`, `.1` → `.2`, … nejstarší se smaže.
fn rotate(path: &Path, keep: usize) {
    for index in (1..=keep).rev() {
        let from = if index == 1 {
            path.to_owned()
        } else {
            rotated_path(path, index - 1)
        };
        let to = rotated_path(path, index);
        if index == keep {
            std::fs::remove_file(&to).ok();
        }
        if from.exists() {
            std::fs::rename(&from, &to).ok();
        }
    }
}

fn rotated_path(path: &Path, index: usize) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

/// Inicializuje tracing: konzole (compact, nebo JSON při
/// `GSR_LOG_FORMAT=json`) + `latest.log` pro dashboard.
/// Úroveň řídí `RUST_LOG`, jinak debug při verbose, jinak info.
pub fn init(verbose: bool) {
    let default_level = if verbose { "debug" } else { "info" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let log_path = log_file_path();
    let file_layer = if log_path.as_os_str().is_empty() {
        None
    } else {
        // Originál latest.log při startu mazal; tady se přesune
        // na .1, aby log předchozího běhu nezmizel.
        if std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 0) {
            rotate(&log_path, keep_from_env());
        }
        let writer = RotatingFileWriter::new(log_path, max_bytes_from_env(), keep_from_env());
        Some(
            tracing_subscriber::fmt::layer()
                .compact()
                .with_ansi(false)
                .with_writer(writer)
                .with_filter(filter.clone()),
        )
    };

    let registry = tracing_subscriber::registry().with(file_layer);
    if std::env::var("GSR_LOG_FORMAT").is_ok_and(|v| v.eq_ignore_ascii_case("json")) {
        registry
            .with(tracing_subscriber::fmt::layer().json().with_filter(filter))
            .init();
    } else {
        registry
            .with(
                tracing_subscriber::fmt::layer()
                    .compact()
                    .with_filter(filter),
            )
            .init();
    }
}

fn max_bytes_from_env() -> u64 {
    std::env::var("GSR_LOG_MAX_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_MAX_BYTES)
}

fn keep_from_env() -> usize {
    std::env::var("GSR_LOG_KEEP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_KEEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_appends_and_rotates_by_size() {
        let dir = std::env::temp_dir().join(format!("gsr-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("latest.log");
        let mut writer = RotatingFileWriter::new(path.to_owned(), 1024, 2);

        writer.write_all(&vec![b'a'; 600]).unwrap();
        writer.write_all(b"\n").unwrap();
        // Další zápis překročí limit → rotace na .1.
        writer.write_all(&vec![b'b'; 600]).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 600);
        assert_eq!(
            std::fs::metadata(dir.join("latest.log.1")).unwrap().len(),
            601
        );

        writer.write_all(&vec![b'c'; 600]).unwrap();
        assert!(dir.join("latest.log.2").exists());
        // Třetí rotace nejstarší (.2) smaže, keep = 2.
        writer.write_all(&vec![b'd'; 600]).unwrap();
        assert_eq!(
            std::fs::read(dir.join("latest.log.2")).unwrap(),
            vec![b'b'; 600]
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
