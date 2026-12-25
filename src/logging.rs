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

use std::collections::VecDeque;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::{Context, SubscriberExt};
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

/// Kolik posledních řádků drží živá konzole pro nové připojení.
pub const CONSOLE_RING_CAPACITY: usize = 500;
/// Kapacita broadcast kanálu konzole; pomalejší klient o řádky
/// přijde (dostane hlášku o vynechání), logování nikdy nečeká.
const CONSOLE_CHANNEL_CAPACITY: usize = 512;

/// Jeden řádek živé konzole v dashboardu (`/dashboard/console`).
#[derive(Debug, Clone, Serialize)]
pub struct ConsoleLine {
    /// Pořadové číslo řádku od startu serveru (od 1).
    pub seq: u64,
    /// Úroveň malými písmeny: error/warn/info/debug/trace.
    pub level: String,
    /// Barevná kategorie řádku pro konzoli i terminál:
    /// `error` (červená), `warn` (žlutá), `friends` (modrá,
    /// zprávy o přátelích), `info` (zelená, běžné zprávy,
    /// které lze ignorovat) a `other` (bílá, zbytek včetně
    /// debug/trace). Starší klienti pole prostě ignorují.
    pub category: String,
    /// Hotový text řádku včetně časové značky (UTC).
    pub text: String,
}

/// Zařadí log řádek do barevné kategorie. Priorita:
/// error > warn > friends > info > other (bílá).
/// Přátelé se poznají podle targetu (moduly friends /
/// invitations / friend_visits) i podle textu zprávy,
/// protože target je součástí hotového řádku.
pub fn console_category(level: &str, text: &str) -> &'static str {
    match level {
        "error" => return "error",
        "warn" => return "warn",
        "info" => {}
        // debug/trace i cokoli neznámého je „zbytek“ – bílá.
        _ => return "other",
    }
    let lower = text.to_lowercase();
    const FRIEND_MARKERS: &[&str] = &[
        "friend",
        "přátel",
        "přítele",
        "přítel",
        "::invitations",
        "invitefriend",
    ];
    if FRIEND_MARKERS.iter().any(|marker| lower.contains(marker)) {
        "friends"
    } else {
        "info"
    }
}

/// ANSI kód barvy kategorie pro terminálový výstup.
fn category_ansi(category: &str) -> &'static str {
    match category {
        "error" => "\x1b[31m",   // červená
        "warn" => "\x1b[33m",    // žlutá
        "friends" => "\x1b[94m", // světle modrá (čitelná na tmavém pozadí)
        "info" => "\x1b[32m",    // zelená
        _ => "\x1b[37m",         // bílá (ostatní)
    }
}

/// Barvy v terminálu jen na skutečný TTY a bez `NO_COLOR`
/// (https://no-color.org) / `TERM=dumb`; přesměrovaný
/// výstup do souboru či pipe zůstane čistý text.
fn terminal_colors_enabled(is_tty: bool, no_color: bool, term: Option<&str>) -> bool {
    is_tty && !no_color && term != Some("dumb")
}

struct ConsoleInner {
    lines: VecDeque<ConsoleLine>,
    next_seq: u64,
}

/// Rozbočovač log řádků pro živou konzoli: ring buffer
/// posledních [`CONSOLE_RING_CAPACITY`] řádků + broadcast
/// kanál pro připojené prohlížeče (SSE). Publikování je
/// neblokující – plný kanál řádky pro pomalého klienta
/// zahodí, server ani logování to nezpomalí.
pub struct ConsoleHub {
    inner: Mutex<ConsoleInner>,
    tx: broadcast::Sender<ConsoleLine>,
}

impl Default for ConsoleHub {
    fn default() -> Self {
        Self::new()
    }
}

impl ConsoleHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CONSOLE_CHANNEL_CAPACITY);
        Self {
            inner: Mutex::new(ConsoleInner {
                lines: VecDeque::with_capacity(CONSOLE_RING_CAPACITY),
                next_seq: 1,
            }),
            tx,
        }
    }

    /// Přidá řádek do ring bufferu a rozešle připojeným
    /// klientům. Nikdy neblokuje ani nepanikaří (logovací
    /// cesta nesmí shodit server).
    pub fn publish(&self, level: &str, text: String) {
        let line = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let category = console_category(level, &text).to_owned();
            let line = ConsoleLine {
                seq: inner.next_seq,
                level: level.to_owned(),
                category,
                text,
            };
            inner.next_seq += 1;
            if inner.lines.len() >= CONSOLE_RING_CAPACITY {
                inner.lines.pop_front();
            }
            inner.lines.push_back(line.clone());
            line
        };
        // Bez připojených klientů send vrátí Err – to je v pořádku.
        let _ = self.tx.send(line);
    }

    /// Atomický snapshot ring bufferu + odběr nových řádků:
    /// mezi snapshotem a odběrem žádný řádek nezmizí ani se
    /// nezduplikuje (obojí pod stejným zámkem jako publish).
    pub fn subscribe(&self) -> (Vec<ConsoleLine>, broadcast::Receiver<ConsoleLine>) {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let snapshot = inner.lines.iter().cloned().collect();
        let rx = self.tx.subscribe();
        (snapshot, rx)
    }
}

static CONSOLE_HUB: OnceLock<Arc<ConsoleHub>> = OnceLock::new();

/// Globální hub živé konzole; tracing layer do něj zapisuje
/// a dashboard z něj čte (viz [`crate::app::AppState`]).
pub fn console_hub() -> Arc<ConsoleHub> {
    Arc::clone(CONSOLE_HUB.get_or_init(|| Arc::new(ConsoleHub::new())))
}

/// Sbírá pole tracing eventu do textu řádku: `message` zvlášť,
/// ostatní pole jako `klíč=hodnota`.
#[derive(Default)]
struct ConsoleVisitor {
    message: String,
    fields: Vec<String>,
}

impl ConsoleVisitor {
    fn push(&mut self, field: &Field, value: String) {
        if field.name() == "message" {
            self.message = value;
        } else {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }
}

impl Visit for ConsoleVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.push(field, format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.push(field, value.to_owned());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.push(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.push(field, value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push(field, value.to_string());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.push(field, value.to_string());
    }
}

/// Tracing layer živé konzole: každý event převede na jeden
/// textový řádek a publikuje do [`ConsoleHub`]. Filtr úrovně
/// sdílí s ostatními layery (`RUST_LOG`), takže konzole ukazuje
/// totéž co terminál a `latest.log`.
struct ConsoleLayer {
    hub: Arc<ConsoleHub>,
}

/// Převede tracing event na (úroveň, jeden textový řádek);
/// sdílí živá konzole i terminálový výstup, aby oba
/// ukazovaly totéž včetně barevné kategorie.
fn format_event(event: &Event<'_>) -> (&'static str, String) {
    let metadata = event.metadata();
    let mut visitor = ConsoleVisitor::default();
    event.record(&mut visitor);
    let level = match *metadata.level() {
        Level::ERROR => "error",
        Level::WARN => "warn",
        Level::INFO => "info",
        Level::DEBUG => "debug",
        Level::TRACE => "trace",
    };
    let mut text = format!(
        "{} {:>5} {}: {}",
        format_utc_now(),
        level.to_uppercase(),
        metadata.target(),
        visitor.message
    );
    if !visitor.fields.is_empty() {
        text.push(' ');
        text.push_str(&visitor.fields.join(" "));
    }
    // Jeden event = jeden řádek, i kdyby zpráva obsahovala
    // zalomení (jinak by se rozbil filtr i zobrazení).
    (level, text.replace(['\r', '\n'], " "))
}

impl<S: Subscriber> Layer<S> for ConsoleLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let (level, text) = format_event(event);
        self.hub.publish(level, text);
    }
}

/// Terminálový výstup ve stejném tvaru jako živá konzole,
/// obarvený podle kategorie (zelená info / žlutá varování /
/// modrá přátelé / červená chyby / bílá ostatní). Barvy
/// jen na TTY a bez `NO_COLOR`; JSON režim je bez barev.
struct TerminalLayer {
    colors: bool,
}

impl<S: Subscriber> Layer<S> for TerminalLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let (level, text) = format_event(event);
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        if self.colors {
            let ansi = category_ansi(console_category(level, &text));
            let _ = writeln!(out, "{ansi}{text}\x1b[0m");
        } else {
            let _ = writeln!(out, "{text}");
        }
    }
}

/// Aktuální čas jako `2026-12-24T04:16:46Z` (UTC, jako
/// časové značky v `latest.log`).
fn format_utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let day_secs = secs % 86_400;
    let (hour, minute, second) = (day_secs / 3600, (day_secs % 3600) / 60, day_secs % 60);
    // Civilní datum z počtu dní od epochy (algoritmus
    // Howarda Hinnanta, bez závislosti na chrono/time).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Inicializuje tracing: konzole (compact, nebo JSON při
/// `GSR_LOG_FORMAT=json`), `latest.log` pro dashboard
/// a živá konzole dashboardu ([`ConsoleLayer`]).
///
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

    let console_layer = ConsoleLayer { hub: console_hub() }.with_filter(filter.clone());
    let registry = tracing_subscriber::registry()
        .with(file_layer)
        .with(console_layer);
    if std::env::var("GSR_LOG_FORMAT").is_ok_and(|v| v.eq_ignore_ascii_case("json")) {
        registry
            .with(tracing_subscriber::fmt::layer().json().with_filter(filter))
            .init();
    } else {
        let colors = terminal_colors_enabled(
            std::io::stdout().is_terminal(),
            std::env::var_os("NO_COLOR").is_some(),
            std::env::var("TERM").ok().as_deref(),
        );
        registry
            .with(TerminalLayer { colors }.with_filter(filter))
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

    #[test]
    fn format_utc_known_values() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        // 2026-12-24T04:16:46Z
        assert_eq!(format_utc(1_798_085_806), "2026-12-24T04:16:46Z");
        // Přestupný den 2024-02-29T23:59:59Z
        assert_eq!(format_utc(1_709_251_199), "2024-02-29T23:59:59Z");
    }

    #[tokio::test]
    async fn console_hub_ring_snapshot_and_live() {
        let hub = ConsoleHub::new();
        for i in 0..(CONSOLE_RING_CAPACITY + 10) {
            hub.publish("info", format!("řádek {i}"));
        }
        let (snapshot, mut rx) = hub.subscribe();
        // Ring drží jen posledních 500, seq pokračuje dál.
        assert_eq!(snapshot.len(), CONSOLE_RING_CAPACITY);
        assert_eq!(snapshot[0].text, "řádek 10");
        assert_eq!(snapshot[0].seq, 11);
        assert_eq!(
            snapshot.last().unwrap().seq,
            (CONSOLE_RING_CAPACITY + 10) as u64
        );

        hub.publish("warn", "živý řádek".to_owned());
        let line = rx.recv().await.unwrap();
        assert_eq!(line.level, "warn");
        assert_eq!(line.text, "živý řádek");
        assert_eq!(line.seq, (CONSOLE_RING_CAPACITY + 11) as u64);
    }

    #[tokio::test]
    async fn console_hub_slow_client_lags_instead_of_blocking() {
        let hub = ConsoleHub::new();
        let (_snapshot, mut rx) = hub.subscribe();
        // Víc řádků, než pojme kanál, bez čtení: publish
        // nesmí blokovat, klient dostane Lagged a pokračuje.
        for i in 0..(CONSOLE_CHANNEL_CAPACITY + 100) {
            hub.publish("info", format!("řádek {i}"));
        }
        match rx.recv().await {
            Err(broadcast::error::RecvError::Lagged(dropped)) => {
                assert!(dropped >= 100, "dropped={dropped}");
            }
            other => panic!("čekal jsem Lagged, dostal {other:?}"),
        }
        // Po Lagged chodí dál nejnovější řádky.
        let line = rx.recv().await.unwrap();
        assert_eq!(line.seq, 101);
    }

    #[test]
    fn console_layer_captures_level_message_and_fields() {
        let hub = Arc::new(ConsoleHub::new());
        let subscriber = tracing_subscriber::registry().with(ConsoleLayer {
            hub: Arc::clone(&hub),
        });
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(users = 3, "databáze připravena");
            tracing::warn!("pozor\nna zalomení");
            tracing::error!(err = "boom", "selhalo");
        });
        let (snapshot, _rx) = hub.subscribe();
        assert_eq!(snapshot.len(), 3);
        assert_eq!(snapshot[0].level, "info");
        assert!(snapshot[0].text.contains("INFO"), "{}", snapshot[0].text);
        assert!(
            snapshot[0].text.contains("databáze připravena users=3"),
            "{}",
            snapshot[0].text
        );
        assert_eq!(snapshot[0].category, "info");
        assert_eq!(snapshot[1].level, "warn");
        assert_eq!(snapshot[1].category, "warn");
        assert_eq!(snapshot[2].category, "error");
        assert!(!snapshot[1].text.contains('\n'), "{}", snapshot[1].text);
        assert_eq!(snapshot[2].level, "error");
        assert!(
            snapshot[2].text.contains("err=boom"),
            "{}",
            snapshot[2].text
        );
        // Časová značka UTC na začátku řádku.
        assert!(snapshot[0].text.ends_with('Z') || snapshot[0].text.contains("T"));
        assert_eq!(&snapshot[0].text[4..5], "-");
    }

    #[test]
    fn console_category_priority_and_friends() {
        // Priorita error > warn > friends > info > other.
        assert_eq!(console_category("error", "friends selhalo"), "error");
        assert_eq!(console_category("warn", "přátelé pozor"), "warn");
        // Přátelé podle textu i targetu v řádku.
        assert_eq!(
            console_category("info", "INFO x::routes::friends: odesílám friendData"),
            "friends"
        );
        assert_eq!(
            console_category("info", "žádost o přátelství vytvořena"),
            "friends"
        );
        assert_eq!(
            console_category("info", "INFO x::routes::invitations: pozvánka přijata"),
            "friends"
        );
        assert_eq!(console_category("info", "server naslouchá"), "info");
        // Zbytek (debug/trace) je bílá kategorie.
        assert_eq!(console_category("debug", "friend detail"), "other");
        assert_eq!(console_category("trace", "detail"), "other");
        // Pozvánka admina do dashboardu není friends zpráva.
        assert_eq!(
            console_category("info", "pozvánka do dashboardu vytvořena"),
            "info"
        );
    }

    #[test]
    fn terminal_colors_respect_no_color_and_tty() {
        assert!(terminal_colors_enabled(true, false, Some("xterm")));
        assert!(!terminal_colors_enabled(false, false, Some("xterm")));
        assert!(!terminal_colors_enabled(true, true, Some("xterm")));
        assert!(!terminal_colors_enabled(true, false, Some("dumb")));
        assert_eq!(category_ansi("info"), "\x1b[32m");
        assert_eq!(category_ansi("warn"), "\x1b[33m");
        assert_eq!(category_ansi("friends"), "\x1b[94m");
        assert_eq!(category_ansi("error"), "\x1b[31m");
        assert_eq!(category_ansi("other"), "\x1b[37m");
    }
}
