//! Konfigurace serveru.
//!
//! Náhrada za `config.json` + `setup.js` originálu. Hodnoty se berou
//! v pořadí: výchozí → `config.toml` → proměnné prostředí (`GSR_*`,
//! pro port navíc kompatibilní `LISTEN_PORT` jako v originálu).

use std::path::{Path, PathBuf};

use rand::RngExt;
use serde::{Deserialize, Serialize};

/// Režim automatických aktualizací z GitHubu (viz `updater`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoUpdateMode {
    /// Nekontrolovat vůbec.
    Off,
    /// Jen kontrolovat a upozornit (log + dashboard), nic nestahovat.
    Check,
    /// Stáhnout, ověřit, zálohovat, nahradit binárku a restartovat.
    Auto,
}

impl std::str::FromStr for AutoUpdateMode {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "check" => Ok(Self::Check),
            "auto" => Ok(Self::Auto),
            other => Err(format!("neznámý auto_update režim {other:?}")),
        }
    }
}

impl AutoUpdateMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Check => "check",
            Self::Auto => "auto",
        }
    }
}

/// Kanál aktualizací: jen stabilní release, nebo i pre-release (alpha/beta/rc).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Alpha,
}

impl std::str::FromStr for UpdateChannel {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Self::Stable),
            "alpha" => Ok(Self::Alpha),
            other => Err(format!("neznámý update_channel {other:?}")),
        }
    }
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Alpha => "alpha",
        }
    }
}

/// Vzdálené úložiště záloh (viz `backup_remote`): po vytvoření
/// lokální zálohy se její kopie best-effort nahraje mimo server.
/// SFTP se záměrně nepodporuje – vyžadovalo by novou těžkou
/// závislost a správu ověřování host klíčů; WebDAV (Nextcloud,
/// ownCloud, Synology, Hetzner Storage Box aj.) pokrývá běžné
/// případy přes stávající reqwest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupRemoteType {
    /// Nenahrávat (výchozí, chování jako dosud).
    Off,
    /// Upload přes WebDAV (HTTP PUT + Basic auth).
    Webdav,
}

impl std::str::FromStr for BackupRemoteType {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "webdav" => Ok(Self::Webdav),
            other => Err(format!("neznámý backup_remote_type {other:?}")),
        }
    }
}

impl BackupRemoteType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Webdav => "webdav",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub verbose: bool,
    pub ip: String,
    pub listen_port: u16,
    pub proxy_port: u16,
    /// Volitelné HTTPS (viz `tls`): false (výchozí) = jen HTTP
    /// na `listen_port` jako dosud, protože herní klient
    /// očekává HTTP. true = navíc druhý, TLS listener na
    /// `https_port` se stejnými routami (dashboard i API);
    /// HTTP listener běží dál, takže zapnutí HTTPS hru
    /// nerozbije. Cookies dashboardů pak dostanou příznak
    /// `Secure`, takže se do dashboardu přihlašuj přes HTTPS
    /// adresu. Změna platí po restartu.
    pub https_enabled: bool,
    /// Port HTTPS listeneru (jen při `https_enabled`); musí
    /// se lišit od `listen_port`, jinak server při startu
    /// skončí s chybou. Výchozích 8443 nevyžaduje root/admin
    /// práva jako 443.
    pub https_port: u16,
    /// Certifikát (řetěz) v PEM formátu pro HTTPS, např.
    /// `fullchain.pem` z Let's Encrypt. Relativní cesta je
    /// vůči pracovnímu adresáři serveru.
    pub https_cert_path: PathBuf,
    /// Privátní klíč v PEM formátu (PKCS#8/RSA/EC, bez
    /// hesla) patřící k `https_cert_path`. Drž ho v tajnosti
    /// a mimo zálohy dat; v config API se neukazuje obsah,
    /// jen cesta.
    pub https_key_path: PathBuf,
    /// Automatické pravidlo Windows Firewallu: true (výchozí)
    /// při interaktivním spuštění na Windows zkontroluje/přidá
    /// příchozí TCP pravidlo „Project Eden (<port>)“ pro
    /// listen_port (a https_port při zapnutém HTTPS), případně
    /// s jedním UAC dotazem na práva správce. Odmítnutí start
    /// neblokuje. false = firewall si spravuje provozovatel sám.
    /// Na Linuxu nemá vliv.
    pub windows_firewall: bool,
    pub data_directory: PathBuf,
    /// Adresář s herními JSON konfiguracemi (ClientConfig/GameplayConfig);
    /// v originálu pevně `configs/` relativně k pracovnímu adresáři.
    pub configs_directory: PathBuf,
    /// Adresář s directions JSON pro director API (originál: `directions/`).
    pub directions_directory: PathBuf,
    pub starting_donuts: i64,
    pub starting_uid: i64,
    pub starting_mid: String,
    pub admin_key: String,
    /// Nouzový reset účtů dashboardu: true při startu smaže
    /// VŠECHNY účty (adminy i moderátory, e-mail/heslo/2FA)
    /// a dashboard znovu nabídne setup prvního admina. Po
    /// resetu volbu zase vypnout, jinak se účty smažou při
    /// každém startu.
    pub admin_reset: bool,
    /// Podpisový klíč id_token JWT (HS256) z connect/token.
    /// Výchozí hodnota je veřejný klíč z originálu, který herní
    /// klient očekává; lze přepsat v config.toml / GSR_JWT_SECRET.
    /// Změna může rozbít přihlášení klienta, viz README.
    pub jwt_secret: String,
    /// Geo/age odpověď identity proxy (v originálu hardcoded).
    pub geo_country: String,
    pub geo_min_age_with_consent: String,
    pub geo_min_legal_contact_age: u32,
    pub geo_min_legal_reg_age: u32,
    pub use_tsto_api: bool,
    pub tsto_api_key: String,
    pub tsto_api_team: String,
    /// Při smazání hráčského účtu poslat přes TSTO API
    /// wipeNotice e-mail (jen když je use_tsto_api zapnuté).
    pub tsto_wipe_notice_enabled: bool,
    pub use_smtp: bool,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_secure: bool,
    pub smtp_user: String,
    pub smtp_pass: String,
    pub serve_dlcs_locally: bool,
    pub local_dlc_folder: String,
    /// Adresář na disku s DLC soubory (originál: `"." +
    /// local_dlc_folder`, tedy `./dlc`).
    pub dlc_directory: PathBuf,
    /// Volitelný upstream pro stahování chybějících DLC souborů
    /// do lokální cache (originál uměl jen statické servírování).
    /// Prázdné = nestahovat; stahuje se jen z této URL.
    pub dlc_upstream_url: String,
    pub backup_directory: PathBuf,
    pub backup_interval_ms: u64,
    pub max_backups: u32,
    /// `/metrics` jen pro admina (originál ho měl veřejný;
    /// false vrací původní chování).
    pub metrics_require_admin: bool,
    /// Autoupdater: "off" | "check" | "auto". Výchozí "check" –
    /// server na novou verzi jen upozorní, sám se bez souhlasu
    /// nerestartuje (viz README, sekce Autoupdater).
    pub auto_update: AutoUpdateMode,
    /// Kanál aktualizací: "stable" (jen stabilní) nebo
    /// "alpha" (včetně pre-release).
    pub update_channel: UpdateChannel,
    /// Rate limit herního API: max. requestů za minutu z jedné
    /// IP (0 = vypnuto). Výchozích 600/min je vysoko nad běžným
    /// hraním; dashboard, DLC ani health se neomezují.
    pub rate_limit_game_per_minute: u32,
    /// Rate limit odesílání ověřovacích kódů e-mailem
    /// (progreg/code + userdash sendCode): max. kódů za
    /// 10 minut na jeden e-mail (0 = vypnuto).
    pub rate_limit_code_email_per_10_minutes: u32,
    /// Totéž na jednu IP (chrání před rozesíláním kódů na
    /// mnoho adres; vyšší než e-mailový limit kvůli sdíleným
    /// IP domácností/NAT). 0 = vypnuto.
    pub rate_limit_code_ip_per_10_minutes: u32,
    /// Veřejná status stránka `/status` (+ `/status.json`):
    /// online stav, počet hráčů, verze a uptime. Neobsahuje
    /// žádná citlivá data. false = endpoint vrací 404.
    pub status_page_enabled: bool,
    /// Název serveru zobrazený na veřejné status stránce.
    pub server_name: String,
    /// Whitelist režim: false (výchozí) = přihlásí se každý
    /// hráč jako dosud; true = do hry se přes connect přihlásí
    /// jen hráči, které admin přidal na whitelist (dashboard
    /// Users). Zabanovaní hráči se nepřihlásí nikdy, bez ohledu
    /// na whitelist. Změna platí po restartu.
    pub whitelist_enabled: bool,
    /// Uvítací donuty pro nového hráče: přičtou se jednou při
    /// vytvoření účtu (navíc ke `starting_donuts`). 0 (výchozí)
    /// nebo záporná hodnota = vypnuto, chování jako dosud.
    pub welcome_donuts: i64,
    /// Denní odměna: donuty za první přihlášení hráče v daný
    /// den (UTC), ať už do hry přes connect, nebo do user
    /// dashboardu. 0 (výchozí) nebo záporná hodnota = vypnuto.
    pub daily_reward_donuts: i64,
    /// Žebříček hráčů v user dashboardu (jen jméno + úroveň
    /// z land dat, žádné e-maily ani MayhemId). Výchozí true;
    /// false sekci i API žebříčku skryje (bez dat).
    pub leaderboard_enabled: bool,
    /// Avatary hráčů: true (výchozí) = hráč si v user
    /// dashboardu nahraje vlastní obrázek (`data/<mayhemId>/
    /// avatar.<ext>`), server ho servíruje na
    /// `GET /avatar/<mayhemId>` a hernímu klientovi přepíše
    /// adresu avatar služby (directions `avatars.url`,
    /// ClientConfig `OriginAvatarsUrl`) na tento server místo
    /// EA Origin. false = upload i endpoint vypnuté (404)
    /// a adresy zůstanou původní Origin URL jako dosud.
    /// Změna platí po restartu.
    pub avatars_enabled: bool,
    /// Vzdálené úložiště záloh: "off" (výchozí) nebo "webdav".
    /// Po vytvoření lokální zálohy (ruční, automatická,
    /// pre-update) se kopie `.zip` + `.json` asynchronně a
    /// best-effort nahraje mimo server; selhání uploadu lokální
    /// zálohu ani běh serveru neovlivní, jen se zaloguje,
    /// zapíše do auditu a případně pošle e-mail (viz níže).
    pub backup_remote_type: BackupRemoteType,
    /// Základní WebDAV URL (např.
    /// `https://cloud.example.com/remote.php/dav/files/user`).
    /// Bez přihlašovacích údajů v URL a bez query/fragmentu;
    /// doporučeno HTTPS (Basic auth jinak jde v otevřené podobě).
    pub backup_remote_url: String,
    /// Uživatel pro WebDAV Basic auth (prázdné = bez auth).
    pub backup_remote_user: String,
    /// Heslo/app password pro WebDAV. V config API dashboardu
    /// se maskuje jako ostatní tajemství; lze zadat přes
    /// prostředí `GSR_BACKUP_REMOTE_PASSWORD`, aby nemuselo
    /// být v `config.toml`.
    pub backup_remote_password: String,
    /// Vzdálený adresář pod `backup_remote_url` (např.
    /// `"gameserver-backups"`; chybějící se zkusí vytvořit
    /// přes MKCOL). Prázdné = přímo do základní URL.
    pub backup_remote_directory: String,
    /// E-mail pro upozornění na selhání zálohy (lokální i
    /// uploadu). Prázdné (výchozí) = neposílat; posílá se jen
    /// když je zároveň zapnuté SMTP (`use_smtp`).
    pub backup_alert_email: String,
    /// Discord Rich Presence (viz `discord_presence`): false
    /// (výchozí) = nic; true = server přes lokální Discord IPC
    /// nastaví aktivitu v běžícím Discord klientovi na stejném
    /// počítači. ID Discord aplikace i text aktivity
    /// („Hosting Project Eden TSTO server by Avariss“) jsou
    /// hardcodované (`discord_presence::APP_ID` /
    /// `PRESENCE_TEXT`), tohle je jediný přepínač; selhání
    /// (Discord neběží) běh serveru nikdy neovlivní. Staré
    /// klíče `discord_app_id` a `discord_presence_text`
    /// v configu se ignorují.
    pub discord_presence_enabled: bool,
    /// Kontrola integrity při startu: true (výchozí) = po
    /// startu na pozadí ověří databázi (`PRAGMA
    /// integrity_check`) a parsovatelnost town souborů
    /// (`data/<mayhemId>/*.land`), výsledek zaloguje do
    /// konzole. Start neblokuje, nic nemaže ani neopravuje
    /// a server kvůli nálezu nespadne. false = nekontrolovat.
    pub integrity_check_on_start: bool,
    /// LRU cache měst v paměti v MiB (viz `town_cache`):
    /// výchozích 64 = opakované načítání města (protoland,
    /// friendData, žebříček, export) nemusí číst disk; disk
    /// zůstává zdrojem pravdy, zápisy jdou vždy na disk
    /// a ruční editace souboru se pozná podle mtime/velikosti.
    /// 0 = cache vypnutá (čte se vždy z disku jako dřív).
    /// Změna platí po restartu.
    pub town_cache_mb: u64,
}

/// Debug záměrně nevypisuje tajemství (admin_key, jwt_secret,
/// tsto_api_key, smtp_pass, backup_remote_password), aby se
/// nedostala do logů ani chybových hlášek. Pole zůstávají
/// String kvůli serializaci do config.toml a generickému
/// dashboardu; zeroize se používá pro lokální kopie hesel/
/// kódů/secretů (viz admin_auth a dashboard), Drop pro
/// Config by rozbil struct-update syntaxi v celém kódu.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("listen_port", &self.listen_port)
            .field("https_enabled", &self.https_enabled)
            .field("admin_key", &"<redacted>")
            .field("jwt_secret", &"<redacted>")
            .field("tsto_api_key", &"<redacted>")
            .field("smtp_pass", &"<redacted>")
            .field("backup_remote_password", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Default for Config {
    /// Výchozí hodnoty přesně podle `DEFAULT_CONFIG` v `setup.js` originálu.
    fn default() -> Self {
        Self {
            verbose: true,
            ip: "0.0.0.0".to_owned(),
            listen_port: 4242,
            proxy_port: 8080,
            https_enabled: false,
            https_port: 8443,
            https_cert_path: PathBuf::from("cert.pem"),
            https_key_path: PathBuf::from("key.pem"),
            windows_firewall: true,
            data_directory: PathBuf::from("data"),
            configs_directory: PathBuf::from("configs"),
            directions_directory: PathBuf::from("directions"),
            starting_donuts: 0,
            starting_uid: 1_000_000_000_000,
            starting_mid: "3042000000000000".to_owned(),
            admin_key: String::new(),
            admin_reset: false,
            // Veřejný kompatibilní klíč z connect.controller.js originálu.
            jwt_secret: "2Tok8RykmQD41uWDv5mI7JTZ7NIhcZAIPtiBm4Z5".to_owned(),
            geo_country: "NO".to_owned(),
            geo_min_age_with_consent: "3".to_owned(),
            geo_min_legal_contact_age: 13,
            geo_min_legal_reg_age: 13,
            use_tsto_api: false,
            tsto_api_key: String::new(),
            tsto_api_team: String::new(),
            tsto_wipe_notice_enabled: true,
            use_smtp: false,
            smtp_host: "mail.example.com".to_owned(),
            smtp_port: 465,
            smtp_secure: true,
            smtp_user: "user".to_owned(),
            smtp_pass: "pass".to_owned(),
            serve_dlcs_locally: true,
            local_dlc_folder: "/dlc".to_owned(),
            dlc_directory: PathBuf::from("dlc"),
            dlc_upstream_url: String::new(),
            backup_directory: PathBuf::from("backups"),
            backup_interval_ms: 21_600_000,
            max_backups: 10,
            metrics_require_admin: true,
            auto_update: AutoUpdateMode::Check,
            update_channel: UpdateChannel::Stable,
            rate_limit_game_per_minute: 600,
            rate_limit_code_email_per_10_minutes: 5,
            rate_limit_code_ip_per_10_minutes: 20,
            status_page_enabled: true,
            server_name: "Project Eden".to_owned(),
            whitelist_enabled: false,
            welcome_donuts: 0,
            daily_reward_donuts: 0,
            leaderboard_enabled: true,
            avatars_enabled: true,
            backup_remote_type: BackupRemoteType::Off,
            backup_remote_url: String::new(),
            backup_remote_user: String::new(),
            backup_remote_password: String::new(),
            backup_remote_directory: String::new(),
            backup_alert_email: String::new(),
            discord_presence_enabled: false,
            integrity_check_on_start: true,
            town_cache_mb: 64,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("nelze přečíst konfiguraci {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("chybná konfigurace {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("nelze uložit konfiguraci {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("chybná hodnota proměnné prostředí {name}: {value:?}")]
    Env { name: String, value: String },
}

impl Config {
    /// Načte konfiguraci ze souboru (pokud existuje) a přepíše ji
    /// proměnnými prostředí. Soubor nevytváří ani nemění.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let mut config = Self::load_file(path)?;
        config.apply_env()?;
        Ok(config)
    }

    fn load_file(path: &Path) -> Result<Self, ConfigError> {
        if path.exists() {
            let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
                path: path.to_owned(),
                source,
            })?;
            toml::from_str(&text).map_err(|source| ConfigError::Parse {
                path: path.to_owned(),
                source,
            })
        } else {
            Ok(Self::default())
        }
    }

    /// Jako [`Config::load`], ale navíc jako `setup.js` originálu:
    /// chybějící soubor vytvoří a prázdný `admin_key` vygeneruje
    /// (32 náhodných bajtů v hexu) a uloží zpět do souboru.
    pub fn load_or_create(path: &Path) -> Result<Self, ConfigError> {
        let existed = path.exists();
        // Ukládá se jen souborová konfigurace – env override do ní nepatří.
        let mut config = Self::load_file(path)?;
        if config.admin_key.is_empty() {
            config.admin_key = generate_admin_key();
            config.save(path)?;
            if existed {
                tracing::info!(path = %path.display(), "admin_key vygenerován a uložen");
            } else {
                tracing::info!(
                    path = %path.display(),
                    "vytvořena výchozí konfigurace – před spuštěním ji zkontroluj"
                );
            }
        } else if !existed {
            config.save(path)?;
        }
        config.apply_env()?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self).expect("Config je vždy serializovatelná");
        std::fs::write(path, text).map_err(|source| ConfigError::Write {
            path: path.to_owned(),
            source,
        })
    }

    /// Cesta k databázi uživatelů – stejně jako originál `data/users.db`.
    pub fn database_path(&self) -> PathBuf {
        self.data_directory.join("users.db")
    }

    fn apply_env(&mut self) -> Result<(), ConfigError> {
        // Kompatibilita s originálem: LISTEN_PORT má přednost před configem.
        if let Ok(port) = std::env::var("LISTEN_PORT") {
            self.listen_port = parse_env("LISTEN_PORT", &port)?;
        }
        if let Ok(v) = std::env::var("GSR_LISTEN_PORT") {
            self.listen_port = parse_env("GSR_LISTEN_PORT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_IP") {
            self.ip = v;
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_ENABLED") {
            self.https_enabled = parse_env("GSR_HTTPS_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_PORT") {
            self.https_port = parse_env("GSR_HTTPS_PORT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_CERT_PATH") {
            self.https_cert_path = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_KEY_PATH") {
            self.https_key_path = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_WINDOWS_FIREWALL") {
            self.windows_firewall = parse_env("GSR_WINDOWS_FIREWALL", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_DATA_DIRECTORY") {
            self.data_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_CONFIGS_DIRECTORY") {
            self.configs_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_DIRECTIONS_DIRECTORY") {
            self.directions_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_ADMIN_KEY") {
            self.admin_key = v;
        }
        if let Ok(v) = std::env::var("GSR_ADMIN_RESET") {
            self.admin_reset = parse_env("GSR_ADMIN_RESET", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_JWT_SECRET") {
            self.jwt_secret = v;
        }
        if let Ok(v) = std::env::var("GSR_VERBOSE") {
            self.verbose = parse_env("GSR_VERBOSE", &v)?;
        }
        // Tajemství a provozní hodnoty z prostředí (Fáze 5).
        if let Ok(v) = std::env::var("GSR_SMTP_HOST") {
            self.smtp_host = v;
        }
        if let Ok(v) = std::env::var("GSR_SMTP_PORT") {
            self.smtp_port = parse_env("GSR_SMTP_PORT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_SMTP_USER") {
            self.smtp_user = v;
        }
        if let Ok(v) = std::env::var("GSR_SMTP_PASS") {
            self.smtp_pass = v;
        }
        if let Ok(v) = std::env::var("GSR_USE_SMTP") {
            self.use_smtp = parse_env("GSR_USE_SMTP", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_DIRECTORY") {
            self.backup_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_INTERVAL_MS") {
            self.backup_interval_ms = parse_env("GSR_BACKUP_INTERVAL_MS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_MAX_BACKUPS") {
            self.max_backups = parse_env("GSR_MAX_BACKUPS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_DLC_UPSTREAM_URL") {
            self.dlc_upstream_url = v;
        }
        if let Ok(v) = std::env::var("GSR_METRICS_REQUIRE_ADMIN") {
            self.metrics_require_admin = parse_env("GSR_METRICS_REQUIRE_ADMIN", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AUTO_UPDATE") {
            self.auto_update = parse_env("GSR_AUTO_UPDATE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_UPDATE_CHANNEL") {
            self.update_channel = parse_env("GSR_UPDATE_CHANNEL", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_GAME_PER_MINUTE") {
            self.rate_limit_game_per_minute = parse_env("GSR_RATE_LIMIT_GAME_PER_MINUTE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_CODE_EMAIL_PER_10_MINUTES") {
            self.rate_limit_code_email_per_10_minutes =
                parse_env("GSR_RATE_LIMIT_CODE_EMAIL_PER_10_MINUTES", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_CODE_IP_PER_10_MINUTES") {
            self.rate_limit_code_ip_per_10_minutes =
                parse_env("GSR_RATE_LIMIT_CODE_IP_PER_10_MINUTES", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_STATUS_PAGE_ENABLED") {
            self.status_page_enabled = parse_env("GSR_STATUS_PAGE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_SERVER_NAME") {
            self.server_name = v;
        }
        if let Ok(v) = std::env::var("GSR_TSTO_WIPE_NOTICE_ENABLED") {
            self.tsto_wipe_notice_enabled = parse_env("GSR_TSTO_WIPE_NOTICE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_WHITELIST_ENABLED") {
            self.whitelist_enabled = parse_env("GSR_WHITELIST_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_WELCOME_DONUTS") {
            self.welcome_donuts = parse_env("GSR_WELCOME_DONUTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_DAILY_REWARD_DONUTS") {
            self.daily_reward_donuts = parse_env("GSR_DAILY_REWARD_DONUTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_LEADERBOARD_ENABLED") {
            self.leaderboard_enabled = parse_env("GSR_LEADERBOARD_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AVATARS_ENABLED") {
            self.avatars_enabled = parse_env("GSR_AVATARS_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_TYPE") {
            self.backup_remote_type = parse_env("GSR_BACKUP_REMOTE_TYPE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_URL") {
            self.backup_remote_url = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_USER") {
            self.backup_remote_user = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_PASSWORD") {
            self.backup_remote_password = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_DIRECTORY") {
            self.backup_remote_directory = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_ALERT_EMAIL") {
            self.backup_alert_email = v;
        }
        if let Ok(v) = std::env::var("GSR_DISCORD_PRESENCE_ENABLED") {
            self.discord_presence_enabled = parse_env("GSR_DISCORD_PRESENCE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_INTEGRITY_CHECK_ON_START") {
            self.integrity_check_on_start = parse_env("GSR_INTEGRITY_CHECK_ON_START", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_CACHE_MB") {
            self.town_cache_mb = parse_env("GSR_TOWN_CACHE_MB", &v)?;
        }
        Ok(())
    }
}

fn parse_env<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, ConfigError> {
    value.parse().map_err(|_| ConfigError::Env {
        name: name.to_owned(),
        value: value.to_owned(),
    })
}

fn generate_admin_key() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_original_setup_js() {
        let c = Config::default();
        assert_eq!(c.listen_port, 4242);
        assert_eq!(c.proxy_port, 8080);
        // HTTPS je výchozí vypnuté (herní klient = HTTP).
        assert!(!c.https_enabled);
        assert_eq!(c.https_port, 8443);
        assert_eq!(c.https_cert_path, PathBuf::from("cert.pem"));
        assert_eq!(c.https_key_path, PathBuf::from("key.pem"));
        assert_eq!(c.starting_uid, 1_000_000_000_000);
        assert_eq!(c.starting_mid, "3042000000000000");
        assert_eq!(c.backup_interval_ms, 21_600_000);
        assert_eq!(c.rate_limit_game_per_minute, 600);
        assert_eq!(c.rate_limit_code_email_per_10_minutes, 5);
        assert_eq!(c.rate_limit_code_ip_per_10_minutes, 20);
        assert!(c.status_page_enabled);
        assert_eq!(c.server_name, "Project Eden");
        assert!(!c.whitelist_enabled);
        assert_eq!(c.welcome_donuts, 0);
        assert_eq!(c.daily_reward_donuts, 0);
        assert!(c.leaderboard_enabled);
        assert!(c.avatars_enabled);
        assert_eq!(c.backup_remote_type, BackupRemoteType::Off);
        assert!(c.backup_remote_url.is_empty());
        assert!(c.backup_remote_password.is_empty());
        assert!(c.backup_alert_email.is_empty());
        assert!(!c.discord_presence_enabled);
        assert!(c.integrity_check_on_start);
        assert_eq!(c.town_cache_mb, 64);
        assert_eq!(c.database_path(), PathBuf::from("data/users.db"));
    }

    #[test]
    fn debug_redacts_secrets() {
        let c = Config {
            admin_key: "tajny-admin-klic".to_owned(),
            smtp_pass: "tajne-smtp-heslo".to_owned(),
            tsto_api_key: "tajny-tsto-klic".to_owned(),
            ..Config::default()
        };
        let debug = format!("{c:?}");
        assert!(!debug.contains("tajny-admin-klic"), "{debug}");
        assert!(!debug.contains("tajne-smtp-heslo"), "{debug}");
        assert!(!debug.contains("tajny-tsto-klic"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn partial_toml_keeps_other_defaults() {
        let dir = std::env::temp_dir().join(format!("gsr-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "listen_port = 9999\nip = \"127.0.0.1\"\n").unwrap();

        let c = Config::load(&path).unwrap();
        assert_eq!(c.listen_port, 9999);
        assert_eq!(c.ip, "127.0.0.1");
        assert_eq!(c.proxy_port, 8080);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn load_or_create_generates_and_persists_admin_key() {
        let dir = std::env::temp_dir().join(format!("gsr-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        let first = Config::load_or_create(&path).unwrap();
        assert_eq!(first.admin_key.len(), 64);
        assert!(first.admin_key.chars().all(|c| c.is_ascii_hexdigit()));

        let second = Config::load_or_create(&path).unwrap();
        assert_eq!(first.admin_key, second.admin_key);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn https_config_parses_from_toml() {
        let config: Config = toml::from_str(
            "https_enabled = true\n\
             https_port = 9443\n\
             https_cert_path = \"tls/fullchain.pem\"\n\
             https_key_path = \"tls/privkey.pem\"\n",
        )
        .unwrap();
        assert!(config.https_enabled);
        assert_eq!(config.https_port, 9443);
        assert_eq!(config.https_cert_path, PathBuf::from("tls/fullchain.pem"));
        assert_eq!(config.https_key_path, PathBuf::from("tls/privkey.pem"));
        // Starý config bez HTTPS klíčů dál funguje (výchozí HTTP).
        let old: Config = toml::from_str("listen_port = 4242\n").unwrap();
        assert!(!old.https_enabled);
    }

    #[test]
    fn backup_remote_config_parses_from_toml() {
        let config: Config = toml::from_str(
            "backup_remote_type = \"webdav\"\n\
             backup_remote_url = \"https://cloud.example.com/dav\"\n\
             backup_alert_email = \"admin@example.com\"\n",
        )
        .unwrap();
        assert_eq!(config.backup_remote_type, BackupRemoteType::Webdav);
        assert_eq!(config.backup_remote_url, "https://cloud.example.com/dav");
        assert_eq!(config.backup_alert_email, "admin@example.com");
        assert!("off".parse::<BackupRemoteType>().is_ok());
        assert!("sftp".parse::<BackupRemoteType>().is_err());
    }

    #[test]
    fn discord_presence_config_parses_from_toml() {
        let config: Config = toml::from_str(
            "discord_presence_enabled = true\n\
             discord_app_id = \"123456789012345678\"\n\
             discord_presence_text = \"Můj TSTO server\"\n",
        )
        .unwrap();
        assert!(config.discord_presence_enabled);
        // Starý config bez Discord klíčů: výchozí vypnuto.
        let old: Config = toml::from_str("listen_port = 4242\n").unwrap();
        assert!(!old.discord_presence_enabled);
        // Staré klíče discord_app_id (i prázdný) a
        // discord_presence_text se ignorují, parsování kvůli
        // nim nesmí spadnout – ID i text jsou hardcodované
        // v discord_presence::APP_ID / PRESENCE_TEXT.
        let legacy: Config = toml::from_str(
            "discord_presence_enabled = true\n\
             discord_app_id = \"\"\n\
             discord_presence_text = \"Cokoliv\"\n",
        )
        .unwrap();
        assert!(legacy.discord_presence_enabled);
    }
}
