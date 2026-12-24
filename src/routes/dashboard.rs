//! Modul 21 · Admin dashboard.
//!
//! Náhrada za `src/routes/dashboardRoutes/dashboard.controller.js`
//! a Pug šablony `views/admin-dashboard` (askama šablony v
//! `templates/dashboard/`). Cesty jsou kompatibilní: `/dashboard`,
//! `/dashboard/{event,users,players,savefiles,backups,config,logs}`,
//! `POST /dashboard/login|logout`, assety pod `/dashboard/assets/`.
//!
//! Přihlášení je e-mailem a heslem (argon2 hash v tabulce
//! `AdminAccount`), volitelně s druhým faktorem TOTP (6místný kód
//! z autentizační aplikace, případně jednorázový záložní kód).
//! Při prvním spuštění bez admin účtu dashboard nabídne setup;
//! setup endpoint funguje, jen dokud žádný účet neexistuje.
//! Cookie po přihlášení obsahuje náhodný server-side session
//! token (HttpOnly, SameSite=Strict, platnost 48 h).
//! Neúspěšná přihlášení omezuje rate limiter (zámek IP i e-mailu).
//!
//! `admin_key` z konfigurace zůstává jen pro API klienty přes
//! hlavičku `x-admin-key` (skripty, metriky); přihlášení klíčem
//! v prohlížeči ani původní cookie `adminKey` už nefunguje.
//! Nouzový reset účtu: `admin_reset = true` v config.toml
//! (viz README).
//!
//! Jazyk (čeština výchozí / angličtina) a vzhled
//! (automaticky podle systému / světlý / tmavý) se volí
//! přepínačem v menu a drží v cookies `dash_lang`
//! a `dash_theme` (viz [`super::dashboard_ui`]).

use std::time::{Duration, Instant};

use askama::Template;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use rand::RngExt;
use serde::Deserialize;
use serde_json::{Value, json};

use super::common::{blocking, now_secs};
use super::dashboard_ui::{Lang, Ui};
use crate::admin_auth;
use crate::app::AppState;
use crate::db::AdminAccount;

pub const ADMIN_SESSION_COOKIE: &str = "adminSession";
const ADMIN_PENDING_COOKIE: &str = "adminPending2fa";
const ADMIN_SESSION_TTL: Duration = Duration::from_secs(48 * 3600);
const PENDING_2FA_TTL: Duration = Duration::from_secs(5 * 60);

/// Porovnání v konstantním čase (délka se prozradí, obsah ne).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Hodnota cookie podle jména z hlavičky `Cookie`.
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=')
            && key == name
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

/// Příznak `Secure` pro cookies dashboardů: jen při zapnutém
/// HTTPS (`https_enabled`), jinak by cookie přes lokální HTTP
/// nefungovala. Při HTTPS se proto do dashboardu přihlašuje
/// přes HTTPS adresu; přes HTTP prohlížeč cookie nepošle.
pub fn cookie_secure_suffix(state: &AppState) -> &'static str {
    if state.config.https_enabled {
        "; Secure"
    } else {
        ""
    }
}

fn admin_key_matches(state: &AppState, candidate: &str) -> bool {
    !state.config.admin_key.is_empty()
        && constant_time_eq(candidate.as_bytes(), state.config.admin_key.as_bytes())
}

/// Je požadavek od přihlášeného admina? Session cookie z loginu,
/// případně hlavička `x-admin-key` pro API klienty (skripty).
pub fn is_admin(state: &AppState, headers: &HeaderMap) -> bool {
    if let Some(session) = cookie_value(headers, ADMIN_SESSION_COOKIE) {
        let mut sessions = state
            .admin_sessions
            .lock()
            .expect("admin sessions mutex je otrávený");
        sessions.retain(|_, (created, _)| created.elapsed() < ADMIN_SESSION_TTL);
        if sessions.contains_key(&session) {
            return true;
        }
    }
    if let Some(key) = headers.get("x-admin-key").and_then(|v| v.to_str().ok())
        && admin_key_matches(state, key)
    {
        return true;
    }
    false
}

/// 401 odpověď admin API ve formátu originálu.
pub fn admin_unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "Invalid or Empty Key").into_response()
}

/// Kdo akci provedl, pro audit log: e-mail přihlášeného
/// admina (session cookie), `x-admin-key` pro API klienty,
/// jinak `unknown`. Nikdy samotný klíč ani token.
pub fn admin_actor(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(session) = cookie_value(headers, ADMIN_SESSION_COOKIE) {
        let mut sessions = state
            .admin_sessions
            .lock()
            .expect("admin sessions mutex je otrávený");
        sessions.retain(|_, (created, _)| created.elapsed() < ADMIN_SESSION_TTL);
        if let Some((_, email)) = sessions.get(&session) {
            return email.clone();
        }
    }
    if let Some(key) = headers.get("x-admin-key").and_then(|v| v.to_str().ok())
        && admin_key_matches(state, key)
    {
        return "x-admin-key".to_owned();
    }
    "unknown".to_owned()
}

/// Zápis do audit logu admin akcí (tabulka `AdminAuditLog`
/// v `users.db`, zobrazení na `/dashboard/audit`). Best
/// effort: selhání zápisu akci nezruší, jen se zaloguje.
/// `detail` nesmí obsahovat citlivá data (hesla, kódy,
/// secrety, tokeny).
pub fn audit(state: &AppState, actor: &str, action: &str, detail: &str) {
    if let Err(err) = state.db.insert_audit_log(actor, action, detail, now_secs()) {
        tracing::error!(%err, action, "zápis do audit logu selhal");
    }
}

fn render<T: Template>(template: T) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            tracing::error!(%err, "render dashboard šablony selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "dashboard/login.html")]
struct LoginPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/setup.html")]
struct SetupPage {
    ui: Ui,
}

/// Jedna položka průvodce prvním spuštěním na hlavní
/// stránce dashboardu.
pub struct ChecklistItem {
    pub label: String,
    pub done: bool,
    pub detail: String,
    /// Odkaz na stránku, kde se položka řeší (prázdné = bez odkazu).
    pub link: String,
    pub link_label: String,
}

#[derive(Template)]
#[template(path = "dashboard/general.html")]
struct GeneralPage {
    ui: Ui,
    checklist: Vec<ChecklistItem>,
    checklist_all_done: bool,
}

#[derive(Template)]
#[template(path = "dashboard/event.html")]
struct EventPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/users.html")]
struct UsersPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/players.html")]
struct PlayersPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/savefiles.html")]
struct SavefilesPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/backups.html")]
struct BackupsPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/config.html")]
struct ConfigPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/logs.html")]
struct LogsPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/security.html")]
struct SecurityPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/audit.html")]
struct AuditPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/bulk.html")]
struct BulkPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/logins.html")]
struct LoginsPage {
    ui: Ui,
}

/// Stránka statistik: SVG grafy se generují na serveru
/// (viz [`crate::stats`]), bez JS knihoven.
#[derive(Template)]
#[template(path = "dashboard/stats.html")]
struct StatsPage {
    ui: Ui,
    days: i64,
    active_svg: String,
    new_svg: String,
    distinct_active: i64,
    new_total: i64,
    total_users: i64,
    unknown_created: i64,
    online: usize,
}

/// Stránka jen pro admina; bez admin účtu setup (první spuštění),
/// bez přihlášení login.
fn admin_page<T: Template>(state: &AppState, headers: &HeaderMap, page: T) -> Response {
    if is_admin(state, headers) {
        return render(page);
    }
    unauthenticated_page(state, headers)
}

fn unauthenticated_page(state: &AppState, headers: &HeaderMap) -> Response {
    let ui = Ui::from_headers(headers);
    match state.db.admin_account() {
        Ok(None) => render(SetupPage { ui }),
        Ok(Some(_)) => render(LoginPage { ui }),
        Err(err) => {
            tracing::error!(%err, "čtení admin účtu selhalo");
            render(LoginPage { ui })
        }
    }
}

macro_rules! page_handler {
    ($name:ident, $page:ident) => {
        async fn $name(State(state): State<AppState>, headers: HeaderMap) -> Response {
            let ui = Ui::from_headers(&headers);
            admin_page(&state, &headers, $page { ui })
        }
    };
}

page_handler!(event, EventPage);
page_handler!(users, UsersPage);
page_handler!(players, PlayersPage);
page_handler!(savefiles, SavefilesPage);
page_handler!(backups, BackupsPage);
page_handler!(config_page, ConfigPage);
page_handler!(logs, LogsPage);
page_handler!(security_page, SecurityPage);
page_handler!(audit_page, AuditPage);
page_handler!(bulk_page, BulkPage);
page_handler!(logins_page, LoginsPage);

// --- Průvodce prvním spuštěním (checklist na General) ---

fn checklist_item(
    label: &str,
    done: bool,
    detail: String,
    link: &str,
    link_label: &str,
) -> ChecklistItem {
    ChecklistItem {
        label: label.to_owned(),
        done,
        detail,
        link: link.to_owned(),
        link_label: link_label.to_owned(),
    }
}

/// Je nastavené odesílání ověřovacích kódů (SMTP, nebo TSTO API)?
/// Výchozí ukázkové SMTP hodnoty se za nastavené nepočítají.
fn email_setup(config: &crate::config::Config, lang: Lang) -> (bool, String) {
    let smtp_ok = config.use_smtp
        && !config.smtp_host.trim().is_empty()
        && config.smtp_host != "mail.example.com"
        && !config.smtp_user.trim().is_empty()
        && !config.smtp_pass.is_empty();
    let tsto_ok = config.use_tsto_api
        && !config.tsto_api_key.trim().is_empty()
        && !config.tsto_api_team.trim().is_empty();
    if smtp_ok && tsto_ok {
        (
            true,
            lang.pick(
                "SMTP i TSTO API jsou zapnuté.",
                "Both SMTP and the TSTO API are enabled.",
            )
            .to_owned(),
        )
    } else if smtp_ok {
        (
            true,
            lang.pick("SMTP je zapnuté.", "SMTP is enabled.").to_owned(),
        )
    } else if tsto_ok {
        (
            true,
            lang.pick("TSTO API je zapnuté.", "The TSTO API is enabled.")
                .to_owned(),
        )
    } else if config.use_smtp {
        (
            false,
            lang.pick(
                "SMTP je zapnuté, ale chybí skutečné údaje (smtp_host/smtp_user/smtp_pass) v config.toml; bez nich se ověřovací kódy neodešlou.",
                "SMTP is enabled but real credentials (smtp_host/smtp_user/smtp_pass) are missing in config.toml; verification codes will not be sent without them.",
            )
            .to_owned(),
        )
    } else if config.use_tsto_api {
        (
            false,
            lang.pick(
                "TSTO API je zapnuté, ale chybí tsto_api_key nebo tsto_api_team v config.toml.",
                "The TSTO API is enabled but tsto_api_key or tsto_api_team is missing in config.toml.",
            )
            .to_owned(),
        )
    } else {
        (
            false,
            lang.pick(
                "SMTP ani TSTO API není zapnuté – ověřovací kódy se neposílají ani nekontrolují. Pro veřejný provoz zapni use_smtp, nebo use_tsto_api v config.toml a server restartuj.",
                "Neither SMTP nor the TSTO API is enabled – verification codes are neither sent nor checked. For public operation enable use_smtp or use_tsto_api in config.toml and restart the server.",
            )
            .to_owned(),
        )
    }
}

/// Počet DLC souborů v adresáři (rekurzivně, s limitem průchodu;
/// README a podobné zástupné soubory se nepočítají).
fn count_dlc_files(dir: &std::path::Path) -> usize {
    let mut count = 0;
    let mut stack = vec![dir.to_owned()];
    let mut visited = 0;
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 10_000 {
                return count;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("README.txt" | ".gitkeep" | ".DS_Store")
            ) {
                count += 1;
            }
        }
    }
    count
}

/// Stav prvního nastavení pro checklist. Čte jen konfiguraci,
/// existenci admin účtu, DLC adresář a seznam záloh – žádné
/// citlivé hodnoty (hesla, klíče) se do stránky nedostanou.
pub fn setup_checklist(state: &AppState) -> Vec<ChecklistItem> {
    setup_checklist_lang(state, Lang::Cs)
}

/// Checklist v zvoleném jazyce dashboardu.
pub fn setup_checklist_lang(state: &AppState, lang: Lang) -> Vec<ChecklistItem> {
    let config = &state.config;
    let mut items = Vec::new();

    let admin_exists = matches!(state.db.admin_account(), Ok(Some(_)));
    items.push(checklist_item(
        lang.pick("Admin účet vytvořen", "Admin account created"),
        admin_exists,
        if admin_exists {
            lang.pick("Přihlášení do dashboardu e-mailem a heslem je nastavené.", "Dashboard login with email and password is set up.").to_owned()
        } else {
            lang.pick("Admin účet zatím neexistuje – odhlas se (nebo otevři dashboard bez x-admin-key) a dokonči setup formulář.", "No admin account exists yet – log out (or open the dashboard without x-admin-key) and complete the setup form.").to_owned()
        },
        "/dashboard/security",
        lang.texts().nav_security,
    ));

    let (email_done, email_detail) = email_setup(config, lang);
    items.push(checklist_item(
        lang.pick("SMTP / TSTO API nastaveno", "SMTP / TSTO API configured"),
        email_done,
        email_detail,
        "/dashboard/config",
        lang.texts().nav_config,
    ));

    let dlc_dir = config.dlc_directory.display().to_string();
    let (dlc_done, dlc_detail) = if !config.serve_dlcs_locally {
        (
            true,
            lang.pick(
                "Lokální servírování DLC je vypnuté (serve_dlcs_locally = false).",
                "Serving DLCs locally is disabled (serve_dlcs_locally = false).",
            )
            .to_owned(),
        )
    } else if !config.dlc_directory.is_dir() {
        (
            false,
            match lang {
                Lang::Cs => format!(
                    "Složka {dlc_dir} neexistuje – vytvoř ji a nahraj do ní DLC soubory hry."
                ),
                Lang::En => format!(
                    "Folder {dlc_dir} does not exist – create it and put the game DLC files in it."
                ),
            },
        )
    } else {
        let files = count_dlc_files(&config.dlc_directory);
        if files > 0 {
            (
                true,
                match lang {
                    Lang::Cs => format!("Složka {dlc_dir} obsahuje {files} souborů."),
                    Lang::En => format!("Folder {dlc_dir} contains {files} files."),
                },
            )
        } else {
            (
                false,
                match lang {
                    Lang::Cs => format!(
                        "Složka {dlc_dir} neobsahuje žádné DLC soubory – nahraj do ní DLC soubory hry, jinak si je klient nestáhne."
                    ),
                    Lang::En => format!(
                        "Folder {dlc_dir} contains no DLC files – put the game DLC files in it, otherwise the client cannot download them."
                    ),
                },
            )
        }
    };
    items.push(checklist_item(
        lang.pick(
            "DLC složka existuje a obsahuje soubory",
            "DLC folder exists and contains files",
        ),
        dlc_done,
        dlc_detail,
        "",
        "",
    ));

    let last_backup_ms = state
        .backups
        .last_backup_ms()
        .into_iter()
        .chain(
            state
                .backups
                .list_backups()
                .first()
                .map(|backup| backup.timestamp)
                .filter(|timestamp| *timestamp > 0),
        )
        .max();
    let (backup_done, backup_detail) = if config.backup_interval_ms == 0 {
        (
            false,
            lang.pick("Automatické zálohy jsou vypnuté (backup_interval_ms = 0). Nastav interval v config.toml, nebo zálohuj ručně.", "Automatic backups are disabled (backup_interval_ms = 0). Set an interval in config.toml, or back up manually.").to_owned(),
        )
    } else if let Some(timestamp) = last_backup_ms {
        (
            true,
            match lang {
                Lang::Cs => format!(
                    "Automatické zálohy běží, poslední záloha: {}.",
                    super::common::iso8601_utc(timestamp / 1000)
                ),
                Lang::En => format!(
                    "Automatic backups are running, last backup: {}.",
                    super::common::iso8601_utc(timestamp / 1000)
                ),
            },
        )
    } else {
        (
            false,
            lang.pick("Automatické zálohy jsou zapnuté, ale zatím žádná neproběhla (první běží krátce po startu) – případně vytvoř zálohu ručně.", "Automatic backups are enabled but none has run yet (the first runs shortly after start) – or create a backup manually.").to_owned(),
        )
    };
    items.push(checklist_item(
        lang.pick(
            "Zálohy zapnuté a poslední záloha proběhla",
            "Backups enabled and the last backup ran",
        ),
        backup_done,
        backup_detail,
        "/dashboard/backups",
        lang.texts().nav_backups,
    ));

    let mode = config.auto_update.as_str();
    let channel = config.update_channel.as_str();
    items.push(checklist_item(
        lang.pick("Autoupdate režim a kanál", "Auto-update mode and channel"),
        config.auto_update != crate::config::AutoUpdateMode::Off,
        if config.auto_update == crate::config::AutoUpdateMode::Off {
            match lang { Lang::Cs => format!("Režim: {mode}, kanál: {channel} – nové verze se nekontrolují. Zvaž auto_update = \"check\" v config.toml."), Lang::En => format!("Mode: {mode}, channel: {channel} – new versions are not checked. Consider auto_update = \"check\" in config.toml.") }
        } else {
            match lang { Lang::Cs => format!("Režim: {mode}, kanál: {channel}."), Lang::En => format!("Mode: {mode}, channel: {channel}.") }
        },
        "/dashboard/config",
        lang.texts().nav_config,
    ));

    items
}

/// Hlavní stránka dashboardu včetně průvodce prvním spuštěním.
/// Checklist se počítá jen pro přihlášeného admina.
async fn general(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return unauthenticated_page(&state, &headers);
    }
    let checklist = setup_checklist_lang(&state, Lang::from_headers(&headers));
    let checklist_all_done = checklist.iter().all(|item| item.done);
    render(GeneralPage {
        ui: Ui::from_headers(&headers),
        checklist,
        checklist_all_done,
    })
}

#[derive(Deserialize)]
struct StatsPageQuery {
    days: Option<i64>,
}

/// Stránka statistik (`/dashboard/stats?days=14|30`): denní
/// aktivní hráči a nové účty jako serverové SVG grafy.
async fn stats_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StatsPageQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return unauthenticated_page(&state, &headers);
    }
    let days = if query.days == Some(30) { 30 } else { 14 };
    match state.db.daily_stats(days, now_secs()) {
        Ok(stats) => render(StatsPage {
            ui: Ui::from_headers(&headers),
            days,
            active_svg: crate::stats::bar_chart_svg(
                &stats.series,
                |day| day.active_players,
                "#0098ED",
                Lang::from_headers(&headers).texts().chart_active,
            ),
            new_svg: crate::stats::bar_chart_svg(
                &stats.series,
                |day| day.new_accounts,
                "#2ecc71",
                Lang::from_headers(&headers).texts().chart_new,
            ),
            distinct_active: stats.distinct_active_players,
            new_total: stats.series.iter().map(|day| day.new_accounts).sum(),
            total_users: stats.total_users,
            unknown_created: stats.unknown_created_accounts,
            online: state.sessions.active_player_count(),
        }),
        Err(err) => {
            tracing::error!(%err, "čtení statistik selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    }
}

// --- Přihlášení, setup a 2FA ---

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn error_response(status: StatusCode, message: &str) -> Response {
    json_response(status, json!({ "error": message }))
}

fn random_token() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn session_cookie(state: &AppState, token: &str) -> String {
    format!(
        "{ADMIN_SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        ADMIN_SESSION_TTL.as_secs(),
        cookie_secure_suffix(state)
    )
}

fn create_session(state: &AppState, email: &str) -> String {
    let token = random_token();
    state
        .admin_sessions
        .lock()
        .expect("admin sessions mutex je otrávený")
        .insert(token.clone(), (Instant::now(), email.to_owned()));
    token
}

/// Klíče rate limiteru: IP (z `x-forwarded-for`, jinak "direct")
/// a e-mail – zámek platí pro oba zvlášť.
fn rate_limit_keys(headers: &HeaderMap, email: &str) -> (String, String) {
    let ip = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("direct");
    (
        format!("ip:{ip}"),
        format!("email:{}", email.trim().to_lowercase()),
    )
}

/// Pokud je přihlášení zamčené, vrátí 429 odpověď.
fn check_rate_limit(state: &AppState, keys: &(String, String)) -> Option<Response> {
    let locked = state
        .login_rate_limiter
        .lock()
        .expect("login rate limiter mutex je otrávený")
        .locked_for(&[&keys.0, &keys.1]);
    locked.map(|remaining| {
        error_response(
            StatusCode::TOO_MANY_REQUESTS,
            &format!(
                "Příliš mnoho neúspěšných pokusů, zkuste to znovu za {} s.",
                remaining.as_secs().max(1)
            ),
        )
    })
}

fn record_login_failure(state: &AppState, keys: &(String, String), email: &str, reason: &str) {
    let newly_locked = state
        .login_rate_limiter
        .lock()
        .expect("login rate limiter mutex je otrávený")
        .record_failure(&[&keys.0, &keys.1]);
    // Nikdy nelogovat hesla ani kódy, jen e-mail a důvod.
    tracing::warn!(email, reason, "neúspěšné přihlášení do admin dashboardu");
    if newly_locked {
        tracing::warn!(email, "přihlášení do admin dashboardu dočasně zamčeno");
    }
}

fn record_login_success(state: &AppState, keys: &(String, String)) {
    state
        .login_rate_limiter
        .lock()
        .expect("login rate limiter mutex je otrávený")
        .record_success(&[&keys.0, &keys.1]);
}

#[derive(Deserialize, Default)]
struct CredentialsBody {
    email: Option<String>,
    password: Option<String>,
    password_confirm: Option<String>,
    code: Option<String>,
    current_password: Option<String>,
    new_password: Option<String>,
}

fn parse_body(body: &axum::body::Bytes) -> CredentialsBody {
    serde_json::from_slice(body).unwrap_or_default()
}

/// POST /dashboard/setup – vytvoření admin účtu při prvním
/// spuštění. Funguje jen dokud žádný účet neexistuje.
async fn setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let email = parsed.email.unwrap_or_default().trim().to_lowercase();
    let password = parsed.password.unwrap_or_default();
    let confirm = parsed.password_confirm.unwrap_or_default();
    let keys = rate_limit_keys(&headers, &email);
    if let Some(response) = check_rate_limit(&state, &keys) {
        return response;
    }
    if !admin_auth::valid_email(&email) {
        return error_response(StatusCode::BAD_REQUEST, "Zadejte platný e-mail.");
    }
    if password.chars().count() < admin_auth::MIN_PASSWORD_LEN {
        return error_response(
            StatusCode::BAD_REQUEST,
            &format!(
                "Heslo musí mít aspoň {} znaků.",
                admin_auth::MIN_PASSWORD_LEN
            ),
        );
    }
    if password != confirm {
        return error_response(StatusCode::BAD_REQUEST, "Hesla se neshodují.");
    }
    blocking(move || {
        let hash = match admin_auth::hash_password(&password) {
            Ok(hash) => hash,
            Err(err) => {
                tracing::error!(%err, "hashování admin hesla selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        match state.db.create_admin_account(&email, &hash, now_secs()) {
            Ok(true) => {
                tracing::info!(email, "vytvořen admin účet dashboardu (setup)");
                audit(&state, &email, "admin_setup", "vytvořen admin účet");
                record_login_success(&state, &keys);
                let token = create_session(&state, &email);
                (
                    StatusCode::OK,
                    [(header::SET_COOKIE, session_cookie(&state, &token))],
                    axum::Json(json!({ "ok": true })),
                )
                    .into_response()
            }
            Ok(false) => {
                record_login_failure(&state, &keys, &email, "setup po vytvoření účtu");
                error_response(
                    StatusCode::CONFLICT,
                    "Admin účet už existuje, setup nelze opakovat.",
                )
            }
            Err(err) => {
                tracing::error!(%err, "vytvoření admin účtu selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/login – první krok: e-mail + heslo.
/// Bez 2FA rovnou session, s 2FA čekající token pro druhý krok.
async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let email = parsed.email.unwrap_or_default().trim().to_lowercase();
    let password = parsed.password.unwrap_or_default();
    let keys = rate_limit_keys(&headers, &email);
    if let Some(response) = check_rate_limit(&state, &keys) {
        return response;
    }
    blocking(move || {
        let account = match state.db.admin_account() {
            Ok(account) => account,
            Err(err) => {
                tracing::error!(%err, "čtení admin účtu selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        let Some(account) = account else {
            return error_response(
                StatusCode::CONFLICT,
                "Admin účet zatím neexistuje, dokončete nejdřív setup.",
            );
        };
        // Stejná odpověď pro špatný e-mail i heslo.
        if account.email != email || !admin_auth::verify_password(&password, &account.password_hash)
        {
            record_login_failure(&state, &keys, &email, "špatný e-mail nebo heslo");
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný e-mail nebo heslo.");
        }
        if account.totp_enabled {
            let pending = random_token();
            let mut pending_map = state
                .admin_pending_2fa
                .lock()
                .expect("admin pending 2fa mutex je otrávený");
            pending_map.retain(|_, (_, created)| created.elapsed() < PENDING_2FA_TTL);
            pending_map.insert(pending.clone(), (email.clone(), Instant::now()));
            return (
                StatusCode::OK,
                [(
                    header::SET_COOKIE,
                    format!(
                        "{ADMIN_PENDING_COOKIE}={pending}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
                        PENDING_2FA_TTL.as_secs(),
                        cookie_secure_suffix(&state)
                    ),
                )],
                axum::Json(json!({ "ok": true, "totp_required": true })),
            )
                .into_response();
        }
        record_login_success(&state, &keys);
        audit(&state, &email, "admin_login", "");
        let token = create_session(&state, &email);
        (
            StatusCode::OK,
            [(header::SET_COOKIE, session_cookie(&state, &token))],
            axum::Json(json!({ "ok": true, "totp_required": false })),
        )
            .into_response()
    })
    .await
}

/// Ověří druhý faktor: TOTP kód, nebo jednorázový záložní kód
/// (ten se při použití spotřebuje).
fn verify_second_factor(state: &AppState, account: &AdminAccount, code: &str) -> bool {
    if let Some(secret) = &account.totp_secret
        && admin_auth::verify_totp(secret, &account.email, code)
    {
        return true;
    }
    let hash = admin_auth::recovery_code_hash(code);
    match state.db.consume_admin_recovery_code(&hash) {
        Ok(consumed) => {
            if consumed {
                tracing::info!(
                    email = %account.email,
                    "přihlášení záložním kódem, kód spotřebován"
                );
            }
            consumed
        }
        Err(err) => {
            tracing::error!(%err, "spotřeba záložního kódu selhala");
            false
        }
    }
}

/// POST /dashboard/login/totp – druhý krok: TOTP/záložní kód
/// s čekajícím tokenem z prvního kroku v cookie.
async fn login_totp(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let code = parsed.code.unwrap_or_default();
    let pending = cookie_value(&headers, ADMIN_PENDING_COOKIE);
    blocking(move || {
        let Some(pending) = pending else {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "Přihlášení vypršelo, přihlaste se znovu.",
            );
        };
        let email = {
            let mut pending_map = state
                .admin_pending_2fa
                .lock()
                .expect("admin pending 2fa mutex je otrávený");
            pending_map.retain(|_, (_, created)| created.elapsed() < PENDING_2FA_TTL);
            pending_map.get(&pending).map(|(email, _)| email.clone())
        };
        let Some(email) = email else {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "Přihlášení vypršelo, přihlaste se znovu.",
            );
        };
        let keys = rate_limit_keys(&headers, &email);
        if let Some(response) = check_rate_limit(&state, &keys) {
            return response;
        }
        let account = match state.db.admin_account() {
            Ok(Some(account)) if account.email == email && account.totp_enabled => account,
            Ok(_) => {
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "Přihlášení vypršelo, přihlaste se znovu.",
                );
            }
            Err(err) => {
                tracing::error!(%err, "čtení admin účtu selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        if !verify_second_factor(&state, &account, &code) {
            record_login_failure(&state, &keys, &email, "špatný 2FA kód");
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        state
            .admin_pending_2fa
            .lock()
            .expect("admin pending 2fa mutex je otrávený")
            .remove(&pending);
        record_login_success(&state, &keys);
        audit(&state, &email, "admin_login", "s 2FA");
        let token = create_session(&state, &email);
        let mut response_headers = HeaderMap::new();
        response_headers.append(
            header::SET_COOKIE,
            session_cookie(&state, &token)
                .parse()
                .expect("cookie hlavička"),
        );
        response_headers.append(
            header::SET_COOKIE,
            format!(
                "{ADMIN_PENDING_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                cookie_secure_suffix(&state)
            )
            .parse()
            .expect("cookie hlavička"),
        );
        (
            StatusCode::OK,
            response_headers,
            axum::Json(json!({ "ok": true })),
        )
            .into_response()
    })
    .await
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = admin_actor(&state, &headers);
    if actor != "unknown" {
        audit(&state, &actor, "admin_logout", "");
    }
    if let Some(session) = cookie_value(&headers, ADMIN_SESSION_COOKIE) {
        state
            .admin_sessions
            .lock()
            .expect("admin sessions mutex je otrávený")
            .remove(&session);
    }
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "{ADMIN_SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                cookie_secure_suffix(&state)
            ),
        )],
        "Logged you out",
    )
        .into_response()
}

// --- Nastavení zabezpečení (jen přihlášený admin) ---

fn load_account(state: &AppState) -> Result<AdminAccount, Response> {
    match state.db.admin_account() {
        Ok(Some(account)) => Ok(account),
        Ok(None) => Err(error_response(
            StatusCode::CONFLICT,
            "Admin účet zatím neexistuje, dokončete nejdřív setup.",
        )),
        Err(err) => {
            tracing::error!(%err, "čtení admin účtu selhalo");
            Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal error",
            ))
        }
    }
}

fn recovery_codes_remaining(account: &AdminAccount) -> usize {
    account
        .recovery_codes_hashes
        .as_deref()
        .and_then(|json| serde_json::from_str::<Vec<String>>(json).ok())
        .map(|hashes| hashes.len())
        .unwrap_or(0)
}

/// GET /dashboard/api/security/status
async fn security_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || match load_account(&state) {
        Ok(account) => json_response(
            StatusCode::OK,
            json!({
                "email": account.email,
                "totp_enabled": account.totp_enabled,
                "recovery_codes_remaining": recovery_codes_remaining(&account),
            }),
        ),
        Err(response) => response,
    })
    .await
}

/// POST /dashboard/api/security/password {current_password, new_password}
async fn security_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let parsed = parse_body(&body);
    let current = parsed.current_password.unwrap_or_default();
    let new = parsed.new_password.unwrap_or_default();
    if new.chars().count() < admin_auth::MIN_PASSWORD_LEN {
        return error_response(
            StatusCode::BAD_REQUEST,
            &format!(
                "Heslo musí mít aspoň {} znaků.",
                admin_auth::MIN_PASSWORD_LEN
            ),
        );
    }
    blocking(move || {
        let account = match load_account(&state) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if !admin_auth::verify_password(&current, &account.password_hash) {
            tracing::warn!(email = %account.email, "změna hesla se špatným současným heslem");
            return error_response(StatusCode::UNAUTHORIZED, "Současné heslo nesouhlasí.");
        }
        let hash = match admin_auth::hash_password(&new) {
            Ok(hash) => hash,
            Err(err) => {
                tracing::error!(%err, "hashování admin hesla selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        match state.db.update_admin_password(&hash) {
            Ok(()) => {
                tracing::info!(email = %account.email, "admin heslo změněno");
                audit(&state, &actor, "admin_password_change", "");
                json_response(StatusCode::OK, json!({ "ok": true }))
            }
            Err(err) => {
                tracing::error!(%err, "uložení admin hesla selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/totp/enable – vygeneruje secret
/// (zatím nepotvrzený) a vrátí ho s otpauth URI a QR SVG.
async fn security_totp_enable(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    blocking(move || {
        let account = match load_account(&state) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if account.totp_enabled {
            return error_response(
                StatusCode::CONFLICT,
                "2FA už je zapnuté, nejdřív ho vypněte.",
            );
        }
        let secret = admin_auth::generate_totp_secret();
        if let Err(err) = state.db.set_admin_totp_secret(&secret) {
            tracing::error!(%err, "uložení TOTP secretu selhalo");
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        }
        audit(&state, &actor, "admin_2fa_setup_started", "");
        let uri = admin_auth::totp_uri(&secret, &account.email).unwrap_or_default();
        let qr_svg = admin_auth::qr_svg(&uri).unwrap_or_default();
        json_response(
            StatusCode::OK,
            json!({ "secret": secret, "otpauth_uri": uri, "qr_svg": qr_svg }),
        )
    })
    .await
}

fn new_recovery_codes_json() -> (Vec<String>, String) {
    let codes = admin_auth::generate_recovery_codes();
    let hashes: Vec<String> = codes
        .iter()
        .map(|code| admin_auth::recovery_code_hash(code))
        .collect();
    let json = serde_json::to_string(&hashes).unwrap_or_else(|_| "[]".to_owned());
    (codes, json)
}

/// POST /dashboard/api/security/totp/confirm {code} – potvrdí
/// zapnutí 2FA kódem z aplikace a vrátí záložní kódy (jednou).
async fn security_totp_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let code = parse_body(&body).code.unwrap_or_default();
    blocking(move || {
        let account = match load_account(&state) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if account.totp_enabled {
            return error_response(StatusCode::CONFLICT, "2FA už je zapnuté.");
        }
        let Some(secret) = &account.totp_secret else {
            return error_response(StatusCode::CONFLICT, "Nejdřív vygenerujte secret pro 2FA.");
        };
        if !admin_auth::verify_totp(secret, &account.email, &code) {
            tracing::warn!(email = %account.email, "potvrzení 2FA se špatným kódem");
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        let (codes, hashes_json) = new_recovery_codes_json();
        match state.db.enable_admin_totp(&hashes_json) {
            Ok(()) => {
                tracing::info!(email = %account.email, "2FA pro admin dashboard zapnuto");
                audit(&state, &actor, "admin_2fa_enabled", "");
                json_response(
                    StatusCode::OK,
                    json!({ "ok": true, "recovery_codes": codes }),
                )
            }
            Err(err) => {
                tracing::error!(%err, "zapnutí 2FA selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/totp/disable {current_password, code}
async fn security_totp_disable(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let parsed = parse_body(&body);
    let password = parsed.current_password.unwrap_or_default();
    let code = parsed.code.unwrap_or_default();
    blocking(move || {
        let account = match load_account(&state) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if !account.totp_enabled {
            return error_response(StatusCode::CONFLICT, "2FA není zapnuté.");
        }
        if !admin_auth::verify_password(&password, &account.password_hash) {
            return error_response(StatusCode::UNAUTHORIZED, "Heslo nesouhlasí.");
        }
        if !verify_second_factor(&state, &account, &code) {
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        match state.db.disable_admin_totp() {
            Ok(()) => {
                tracing::info!(email = %account.email, "2FA pro admin dashboard vypnuto");
                audit(&state, &actor, "admin_2fa_disabled", "");
                json_response(StatusCode::OK, json!({ "ok": true }))
            }
            Err(err) => {
                tracing::error!(%err, "vypnutí 2FA selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/recovery/regenerate
/// {current_password, code?} – nové záložní kódy (staré přestanou
/// platit), zobrazené jen jednou. Kód je potřeba, jen když je
/// 2FA zapnuté.
async fn security_recovery_regenerate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let parsed = parse_body(&body);
    let password = parsed.current_password.unwrap_or_default();
    let code = parsed.code.unwrap_or_default();
    blocking(move || {
        let account = match load_account(&state) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if !admin_auth::verify_password(&password, &account.password_hash) {
            return error_response(StatusCode::UNAUTHORIZED, "Heslo nesouhlasí.");
        }
        if account.totp_enabled && !verify_second_factor(&state, &account, &code) {
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        let (codes, hashes_json) = new_recovery_codes_json();
        match state.db.set_admin_recovery_codes(&hashes_json) {
            Ok(()) => {
                tracing::info!(email = %account.email, "záložní kódy admina přegenerovány");
                audit(&state, &actor, "admin_recovery_codes_regenerated", "");
                json_response(
                    StatusCode::OK,
                    json!({ "ok": true, "recovery_codes": codes }),
                )
            }
            Err(err) => {
                tracing::error!(%err, "uložení záložních kódů selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// GET /dashboard/api/audit?limit=200 – poslední záznamy
/// audit logu admin akcí (nejnovější první), jen pro admina.
async fn audit_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let limit: i64 = query
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    blocking(move || match state.db.list_audit_log(limit) {
        Ok(entries) => json_response(
            StatusCode::OK,
            json!({
                "data": entries.iter().map(|e| json!({
                    "id": e.id,
                    "actor": e.actor,
                    "action": e.action,
                    "detail": e.detail,
                    "created_at": e.created_at,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(err) => {
            tracing::error!(%err, "čtení audit logu selhalo");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
        }
    })
    .await
}

fn asset(content_type: &'static str, body: &'static [u8]) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        body,
    )
        .into_response()
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(general))
        .route("/event", get(event))
        .route("/users", get(users))
        .route("/players", get(players))
        .route("/savefiles", get(savefiles))
        .route("/backups", get(backups))
        .route("/config", get(config_page))
        .route("/logs", get(logs))
        .route("/security", get(security_page))
        .route("/audit", get(audit_page))
        .route("/bulk", get(bulk_page))
        .route("/logins", get(logins_page))
        .route("/stats", get(stats_page))
        .route("/setup", post(setup))
        .route("/login", post(login))
        .route("/login/totp", post(login_totp))
        .route("/logout", post(logout))
        .route("/api/audit", get(audit_list))
        .route("/api/security/status", get(security_status))
        .route("/api/security/password", post(security_password))
        .route("/api/security/totp/enable", post(security_totp_enable))
        .route("/api/security/totp/confirm", post(security_totp_confirm))
        .route("/api/security/totp/disable", post(security_totp_disable))
        .route(
            "/api/security/recovery/regenerate",
            post(security_recovery_regenerate),
        )
        .route(
            "/assets/dashboard.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_bytes!("../../assets/dashboard.css"),
                )
            }),
        )
        .route(
            "/assets/userdash.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_bytes!("../../assets/userdash.css"),
                )
            }),
        )
        .route(
            "/assets/events.json",
            get(|| async {
                asset(
                    "application/json",
                    include_bytes!("../../assets/events.json"),
                )
            }),
        )
        .route(
            "/assets/userdash.jpg",
            // Obrázek je uložený jako base64 text (assets/userdash.jpg.b64),
            // aby šel nahrát přes textový snapshot push na GitHub.
            get(|| async {
                use base64::Engine;
                static JPG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
                let bytes = JPG.get_or_init(|| {
                    let encoded: String = include_str!("../../assets/userdash.jpg.b64")
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .unwrap_or_default()
                });
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "image/jpeg"),
                        (header::CACHE_CONTROL, "public, max-age=3600"),
                    ],
                    bytes.clone(),
                )
                    .into_response()
            }),
        )
        .nest("/api", super::dashboard_api::router())
}
