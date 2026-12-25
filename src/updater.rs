//! Autoupdater – kontrola a instalace nových verzí z GitHub releasů.
//!
//! Režimy (`auto_update` v configu):
//! - `off` – nekontroluje se nic,
//! - `check` (výchozí) – jen kontrola + upozornění v logu a dashboardu,
//! - `auto` – stažení balíčku pro aktuální OS, ověření SHA256 proti
//!   `SHA256SUMS.txt` z release, záloha dat, nahrazení binárky
//!   a restart procesu. V Dockeru se `auto` chová jako `check`
//!   (aktualizace patří do nového image).
//!
//! Kanál (`update_channel`): `stable` bere jen stabilní release,
//! `alpha` i pre-release. Repozitář je veřejný, takže se stahuje
//! bez autentizace a žádný GitHub token není potřeba.
//!
//! Chyby aktualizace server nikdy neshodí – jen se zalogují a uloží
//! do stavu pro dashboard.

use std::cmp::Ordering;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::app::AppState;
use crate::config::{AutoUpdateMode, Config, UpdateChannel};

/// Aktuální verze binárky (z Cargo.toml).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Oficiální repozitář s releasy. Záměrně pevně v kódu a ne
/// v konfiguraci – aktualizace se stahují vždy jen z našich zdrojů.
pub const UPDATE_REPO: &str = "markvart68-source/Project-Eden";

/// Maximální velikost staženého balíčku (ochrana před nesmyslnou odpovědí).
const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;

// ---------------------------------------------------------------------
// Verze (semver včetně prerelease, vlastní porovnání bez závislosti)
// ---------------------------------------------------------------------

/// Rozparsovaná verze, např. `0.1.0-alpha.3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// Prerelease identifikátory (`alpha.3` → ["alpha", "3"]); prázdné = stabilní.
    pub prerelease: Vec<String>,
}

impl Version {
    /// Parsuje `v0.1.0-alpha.3`, `0.1.0` apod. Build metadata (`+...`) ignoruje.
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim().trim_start_matches('v');
        let raw = raw.split('+').next()?;
        let (core, prerelease) = match raw.split_once('-') {
            Some((core, pre)) => (core, pre),
            None => (raw, ""),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let prerelease = if prerelease.is_empty() {
            Vec::new()
        } else {
            prerelease.split('.').map(str::to_owned).collect()
        };
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let core =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core != Ordering::Equal {
            return core;
        }
        // Semver: stabilní verze > prerelease téže verze.
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => cmp_prerelease(&self.prerelease, &other.prerelease),
        }
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Porovnání prerelease identifikátorů dle semver: číselné se porovnávají
/// číselně (alpha.10 > alpha.9) a mají přednost před alfanumerickými,
/// kratší sada je menší, pokud je prefixem delší.
fn cmp_prerelease(a: &[String], b: &[String]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(nx), Ok(ny)) => nx.cmp(&ny),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => x.cmp(y),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

// ---------------------------------------------------------------------
// GitHub release model + výběr
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct GithubAsset {
    pub name: String,
    /// API URL assetu; se `Accept: application/octet-stream` vrací obsah
    /// souboru (veřejný repozitář, bez autentizace).
    pub url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<GithubAsset>,
}

/// Vybraná dostupná aktualizace.
#[derive(Debug, Clone, Serialize)]
pub struct AvailableUpdate {
    pub version: String,
    pub tag: String,
    pub prerelease: bool,
    pub html_url: String,
    pub asset_name: String,
    #[serde(skip)]
    pub asset_url: String,
    #[serde(skip)]
    pub checksums_url: Option<String>,
}

/// Přípona balíčku pro aktuální OS (názvy z release workflow).
pub fn package_suffix() -> &'static str {
    if cfg!(windows) {
        "windows-x64.zip"
    } else {
        "ubuntu-x64.tar.gz"
    }
}

/// Vybere nejnovější release pro kanál, který je novější než `current`
/// a má balíček pro tento OS. Drafty se ignorují.
pub fn select_update(
    releases: &[GithubRelease],
    channel: UpdateChannel,
    current: &Version,
    suffix: &str,
) -> Option<AvailableUpdate> {
    let mut best: Option<(Version, &GithubRelease, &GithubAsset)> = None;
    for release in releases {
        if release.draft {
            continue;
        }
        let Some(version) = Version::parse(&release.tag_name) else {
            continue;
        };
        let is_pre = release.prerelease || version.is_prerelease();
        if channel == UpdateChannel::Stable && is_pre {
            continue;
        }
        if version <= *current {
            continue;
        }
        let Some(asset) = release.assets.iter().find(|a| a.name.ends_with(suffix)) else {
            continue;
        };
        if best.as_ref().is_none_or(|(v, _, _)| version > *v) {
            best = Some((version, release, asset));
        }
    }
    let (version, release, asset) = best?;
    let checksums_url = release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .map(|a| a.url.clone());
    Some(AvailableUpdate {
        version: version_string(&version),
        tag: release.tag_name.clone(),
        prerelease: release.prerelease || version.is_prerelease(),
        html_url: release.html_url.clone(),
        asset_name: asset.name.clone(),
        asset_url: asset.url.clone(),
        checksums_url,
    })
}

fn version_string(version: &Version) -> String {
    let mut text = format!("{}.{}.{}", version.major, version.minor, version.patch);
    if !version.prerelease.is_empty() {
        text.push('-');
        text.push_str(&version.prerelease.join("."));
    }
    text
}

/// Parsuje `SHA256SUMS.txt` (řádky `<hex>  <jméno>` nebo `<hex> *<jméno>`).
pub fn parse_sha256sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                Some((hash.to_ascii_lowercase(), name.to_owned()))
            } else {
                None
            }
        })
        .collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------
// Stav pro dashboard
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateStatus {
    pub current_version: String,
    pub mode: String,
    pub channel: String,
    pub in_docker: bool,
    /// Unix čas poslední kontroly (0 = zatím žádná).
    pub last_check_unix: i64,
    pub available: Option<AvailableUpdate>,
    /// Poslední chyba kontroly/instalace (pro dashboard).
    pub last_error: Option<String>,
    /// Právě běží kontrola nebo instalace.
    pub busy: bool,
    /// Aktualizace byla nainstalována a server se restartuje.
    pub restarting: bool,
}

#[derive(Default)]
pub struct UpdaterState {
    status: Mutex<UpdateStatus>,
}

impl UpdaterState {
    pub fn new(config: &Config) -> Self {
        Self {
            status: Mutex::new(UpdateStatus {
                current_version: CURRENT_VERSION.to_owned(),
                mode: config.auto_update.as_str().to_owned(),
                channel: config.update_channel.as_str().to_owned(),
                in_docker: in_docker(),
                ..Default::default()
            }),
        }
    }

    pub fn snapshot(&self) -> UpdateStatus {
        self.status.lock().expect("updater mutex").clone()
    }

    fn update<F: FnOnce(&mut UpdateStatus)>(&self, f: F) {
        f(&mut self.status.lock().expect("updater mutex"));
    }

    /// Atomicky označí práci jako běžící; false = už něco běží.
    fn try_begin(&self) -> bool {
        let mut status = self.status.lock().expect("updater mutex");
        if status.busy {
            return false;
        }
        status.busy = true;
        true
    }

    fn end(&self) {
        self.update(|s| s.busy = false);
    }
}

/// Běžíme v Dockeru? Pak binárku neaktualizujeme (patří do image).
pub fn in_docker() -> bool {
    Path::new("/.dockerenv").exists()
}

// ---------------------------------------------------------------------
// Restart po aktualizaci (graceful přes main)
// ---------------------------------------------------------------------

static SHUTDOWN_TX: OnceLock<tokio::sync::watch::Sender<bool>> = OnceLock::new();
static PENDING_RESTART: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Main zaregistruje kanál pro graceful shutdown vyvolaný updaterem.
pub fn register_shutdown(tx: tokio::sync::watch::Sender<bool>) {
    let _ = SHUTDOWN_TX.set(tx);
}

/// Po graceful shutdownu má main spustit tuto binárku (novou verzi).
pub fn take_pending_restart() -> Option<PathBuf> {
    PENDING_RESTART.lock().expect("restart mutex").take()
}

fn request_restart(exe: PathBuf) {
    *PENDING_RESTART.lock().expect("restart mutex") = Some(exe);
    if let Some(tx) = SHUTDOWN_TX.get() {
        let _ = tx.send(true);
    } else {
        // Bez registrovaného kanálu (nemělo by nastat) aspoň tvrdý exit;
        // záloha dat už je hotová.
        tracing::warn!("updater: chybí shutdown kanál, ukončuji proces přímo");
        std::process::exit(0);
    }
}

/// Úklid `.old` binárky po předchozí aktualizaci (hlavně Windows,
/// kde běžící exe nešlo smazat rovnou).
pub fn cleanup_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let old = old_binary_path(&exe);
        if old.exists() {
            match std::fs::remove_file(&old) {
                Ok(()) => {
                    tracing::info!(path = %old.display(), "odstraněna stará binárka po aktualizaci");
                }
                Err(err) => {
                    tracing::debug!(%err, path = %old.display(), "starou binárku se nepodařilo odstranit");
                }
            }
        }
    }
}

fn old_binary_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

// ---------------------------------------------------------------------
// Kontrola a instalace
// ---------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("GitHub API: {0}")]
    Api(String),
    #[error("síť: {0}")]
    Network(#[from] reqwest::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

fn github_client() -> Result<reqwest::Client, UpdateError> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::ACCEPT,
        "application/vnd.github+json".parse().expect("hlavička"),
    );
    headers.insert(
        "X-GitHub-Api-Version",
        "2022-11-28".parse().expect("hlavička"),
    );
    Ok(reqwest::Client::builder()
        .user_agent(format!("project-eden/{CURRENT_VERSION}"))
        .default_headers(headers)
        .timeout(std::time::Duration::from_secs(60))
        .build()?)
}

/// Stáhne seznam releasů z GitHub API.
pub async fn fetch_releases() -> Result<Vec<GithubRelease>, UpdateError> {
    let url = format!("https://api.github.com/repos/{UPDATE_REPO}/releases?per_page=20");
    let response = github_client()?.get(&url).send().await?;
    let status = response.status();
    if !status.is_success() {
        let hint = if status.as_u16() == 403 {
            " (pravděpodobně limit GitHub API pro neautentizované požadavky)"
        } else {
            ""
        };
        return Err(UpdateError::Api(format!("HTTP {status}{hint}")));
    }
    Ok(response.json().await?)
}

/// Jedna kontrola aktualizací; výsledek zapíše do stavu.
/// V režimu `auto` (mimo Docker) nalezenou aktualizaci rovnou nainstaluje.
pub async fn check(state: &AppState, install_if_auto: bool) {
    if !state.updater.try_begin() {
        tracing::debug!("updater: kontrola už běží, přeskakuji");
        return;
    }
    let result = check_inner(state, install_if_auto).await;
    state.updater.end();
    if let Err(err) = result {
        tracing::warn!(%err, "kontrola aktualizací selhala");
        state.updater.update(|s| {
            s.last_error = Some(err.to_string());
            s.last_check_unix = now_unix();
        });
    }
}

async fn check_inner(state: &AppState, install_if_auto: bool) -> Result<(), UpdateError> {
    let config = &state.config;
    let releases = fetch_releases().await?;
    let current = Version::parse(CURRENT_VERSION)
        .ok_or_else(|| UpdateError::Other("neplatná vlastní verze".to_owned()))?;
    let available = select_update(&releases, config.update_channel, &current, package_suffix());
    state.updater.update(|s| {
        s.last_check_unix = now_unix();
        s.last_error = None;
        s.available = available.clone();
    });
    match &available {
        None => tracing::info!(
            version = CURRENT_VERSION,
            channel = config.update_channel.as_str(),
            "žádná novější verze k dispozici"
        ),
        Some(update) => tracing::info!(
            current = CURRENT_VERSION,
            available = %update.version,
            prerelease = update.prerelease,
            url = %update.html_url,
            "je dostupná nová verze serveru"
        ),
    }
    if install_if_auto
        && config.auto_update == AutoUpdateMode::Auto
        && let Some(update) = available
    {
        if in_docker() {
            tracing::warn!(
                "auto_update=auto v Dockeru neinstaluji – aktualizuj image (docker compose up -d --build)"
            );
        } else {
            install(state, &update).await?;
        }
    }
    Ok(())
}

/// Ruční instalace z dashboardu („Aktualizovat nyní“).
/// Nejdřív znovu zkontroluje, pak nainstaluje a restartuje.
pub async fn install_latest(state: &AppState) {
    if in_docker() {
        state.updater.update(|s| {
            s.last_error = Some(
                "V Dockeru se binárka neaktualizuje – použij nový image (docker compose up -d --build)."
                    .to_owned(),
            );
        });
        return;
    }
    if !state.updater.try_begin() {
        return;
    }
    let result = async {
        let releases = fetch_releases().await?;
        let current = Version::parse(CURRENT_VERSION)
            .ok_or_else(|| UpdateError::Other("neplatná vlastní verze".to_owned()))?;
        let update = select_update(
            &releases,
            state.config.update_channel,
            &current,
            package_suffix(),
        )
        .ok_or_else(|| UpdateError::Other("žádná novější verze není k dispozici".to_owned()))?;
        state.updater.update(|s| {
            s.last_check_unix = now_unix();
            s.available = Some(update.clone());
        });
        install(state, &update).await
    }
    .await;
    state.updater.end();
    if let Err(err) = result {
        tracing::error!(%err, "instalace aktualizace selhala");
        state
            .updater
            .update(|s| s.last_error = Some(err.to_string()));
    }
}

/// Stažení + ověření + záloha + nahrazení binárky + restart.
async fn install(state: &AppState, update: &AvailableUpdate) -> Result<(), UpdateError> {
    tracing::info!(version = %update.version, asset = %update.asset_name, "stahuji aktualizaci");
    let client = github_client()?;
    let package = download_asset(&client, &update.asset_url).await?;

    // Ověření SHA256 proti SHA256SUMS.txt z téhož release.
    let Some(checksums_url) = &update.checksums_url else {
        return Err(UpdateError::Other(
            "release nemá SHA256SUMS.txt, aktualizaci bez ověření neinstaluji".to_owned(),
        ));
    };
    let sums_text =
        String::from_utf8_lossy(&download_asset(&client, checksums_url).await?).into_owned();
    let expected = parse_sha256sums(&sums_text)
        .into_iter()
        .find(|(_, name)| name == &update.asset_name)
        .map(|(hash, _)| hash)
        .ok_or_else(|| {
            UpdateError::Other(format!(
                "v SHA256SUMS.txt chybí záznam pro {}",
                update.asset_name
            ))
        })?;
    let actual = sha256_hex(&package);
    if actual != expected {
        return Err(UpdateError::Other(format!(
            "SHA256 nesedí pro {} (čekáno {expected}, staženo {actual})",
            update.asset_name
        )));
    }
    tracing::info!("SHA256 balíčku ověřeno");

    // Rozbalení jen binárek do staging složky updates/<verze>/.
    let staging = PathBuf::from("updates").join(&update.version);
    let staged = extract_binaries(&package, &update.asset_name, &staging)?;
    let server_binary = staged
        .iter()
        .find(|p| {
            p.file_name().is_some_and(|n| {
                n == "project-eden-server"
                    || n == "project-eden-server.exe"
                    // Staré názvy binárky serveru. Pozor: samotné
                    // "Project-Eden.exe" je launcher, ne server.
                    || n == "project-eden"
                    || n == "project-eden.exe"
                    || n == "gameserver-reborn"
                    || n == "gameserver-reborn.exe"
            })
        })
        .cloned()
        .ok_or_else(|| UpdateError::Other("v balíčku chybí binárka serveru".to_owned()))?;

    // Záloha dat před aktualizací (stejný mechanismus jako ruční zálohy).
    let backup_state = state.clone();
    let backup = tokio::task::spawn_blocking(move || {
        if let Err(err) = backup_state.db.checkpoint() {
            tracing::warn!(%err, "WAL checkpoint před aktualizací selhal");
        }
        backup_state.backups.create_backup("pre-update")
    })
    .await
    .map_err(|err| UpdateError::Other(format!("backup task: {err}")))?
    .map_err(|err| {
        crate::backup_remote::report_backup_failure(
            state,
            "system",
            "system",
            "záloha před aktualizací",
            &err.to_string(),
        );
        UpdateError::Other(format!("záloha před aktualizací selhala: {err}"))
    })?;
    tracing::info!(backup = %backup.name, "záloha před aktualizací hotová");
    // Best-effort upload mimo server; restart po aktualizaci ho
    // může přerušit, lokální záloha tím není dotčená.
    crate::backup_remote::spawn_after_backup_created(state, "system", "system", &backup.name);

    // Nahrazení binárky (a launcheru, pokud je vedle serveru).
    let exe = std::env::current_exe()?;
    replace_binary(&server_binary, &exe)?;
    if cfg!(windows)
        && let Some(launcher) = staged.iter().find(|p| {
            p.file_name()
                .is_some_and(|n| n == "Project-Eden.exe" || n == "GameServer-Reborn.exe")
        })
        && let Some(dir) = exe.parent()
    {
        // Aktualizuj launcher pod názvem, který už vedle serveru je.
        let target = if dir.join("Project-Eden.exe").exists() {
            dir.join("Project-Eden.exe")
        } else {
            dir.join("GameServer-Reborn.exe")
        };
        if target.exists()
            && let Err(err) = replace_binary(launcher, &target)
        {
            tracing::warn!(%err, "launcher se nepodařilo aktualizovat (server ano)");
        }
    }

    tracing::info!(
        version = %update.version,
        "aktualizace nainstalována, restartuji server"
    );
    state.updater.update(|s| {
        s.restarting = true;
        s.available = None;
        s.last_error = None;
    });
    // Krátká prodleva, ať stihne doběhnout odpověď dashboardu/log.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    request_restart(exe);
    Ok(())
}

async fn download_asset(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, UpdateError> {
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        return Err(UpdateError::Api(format!("stažení assetu: HTTP {status}")));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_PACKAGE_BYTES)
    {
        return Err(UpdateError::Other("balíček je podezřele velký".to_owned()));
    }
    let bytes = response.bytes().await?;
    if bytes.len() as u64 > MAX_PACKAGE_BYTES {
        return Err(UpdateError::Other("balíček je podezřele velký".to_owned()));
    }
    Ok(bytes.to_vec())
}

/// Názvy souborů, které z balíčku vytahujeme (zbytek balíčku
/// – configy, skripty, README – se při aktualizaci nemění).
fn wanted_binaries() -> &'static [&'static str] {
    if cfg!(windows) {
        &[
            "project-eden-server.exe",
            "Project-Eden.exe",
            // Staré názvy serveru a launcheru.
            "project-eden.exe",
            "gameserver-reborn.exe",
            "GameServer-Reborn.exe",
        ]
    } else {
        &["project-eden-server", "project-eden", "gameserver-reborn"]
    }
}

/// Rozbalí z archivu jen chtěné binárky do `staging`.
/// Cesty z archivu se nikdy nepoužijí přímo (ochrana proti traversal) –
/// zapisuje se vždy pod pevný název souboru do staging složky.
fn extract_binaries(
    package: &[u8],
    asset_name: &str,
    staging: &Path,
) -> Result<Vec<PathBuf>, UpdateError> {
    std::fs::create_dir_all(staging)?;
    let wanted = wanted_binaries();
    let mut extracted = Vec::new();
    let mut write_one = |name: &str, data: &[u8]| -> Result<(), UpdateError> {
        // Windows nerozlišuje velikost písmen: "Project-Eden.exe" a
        // "project-eden.exe" by se ve staging složce přepsaly.
        if extracted.iter().any(|p: &PathBuf| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
        }) {
            return Ok(());
        }
        let target = staging.join(name);
        std::fs::write(&target, data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))?;
        }
        extracted.push(target);
        Ok(())
    };
    if asset_name.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(package))
            .map_err(|err| UpdateError::Other(format!("neplatný zip balíček: {err}")))?;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|err| UpdateError::Other(format!("zip položka: {err}")))?;
            // Jen basename; zapisuje se pod pevný název do staging,
            // takže ani "../../gameserver-reborn" nikam neuteče.
            let Ok(raw_name) = entry.name() else {
                continue;
            };
            let name = raw_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_owned();
            if wanted.contains(&name.as_str()) {
                let mut data = Vec::new();
                entry.read_to_end(&mut data)?;
                write_one(&name, &data)?;
            }
        }
    } else if asset_name.ends_with(".tar.gz") {
        let decoder = flate2::read::GzDecoder::new(package);
        let mut archive = tar::Archive::new(decoder);
        for entry in archive.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if wanted.contains(&name.as_str()) {
                let mut data = Vec::new();
                entry.read_to_end(&mut data)?;
                write_one(&name, &data)?;
            }
        }
    } else {
        return Err(UpdateError::Other(format!(
            "neznámý formát balíčku {asset_name}"
        )));
    }
    if extracted.is_empty() {
        return Err(UpdateError::Other(
            "v balíčku není žádná binárka serveru".to_owned(),
        ));
    }
    Ok(extracted)
}

/// Nahradí cílovou binárku novou. Unix: zápis vedle + rename přes
/// běžící binárku. Windows: běžící exe nejde přepsat, ale jde
/// přejmenovat na `.old` (uklidí se při příštím startu).
fn replace_binary(staged: &Path, target: &Path) -> Result<(), UpdateError> {
    #[cfg(windows)]
    {
        let old = old_binary_path(target);
        if old.exists() {
            let _ = std::fs::remove_file(&old);
        }
        if target.exists() {
            std::fs::rename(target, &old)?;
        }
        if let Err(err) = std::fs::copy(staged, target) {
            // Pokus o návrat původní binárky, ať server nezůstane bez exe.
            let _ = std::fs::rename(&old, target);
            return Err(err.into());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let dir = target
            .parent()
            .ok_or_else(|| UpdateError::Other("binárka nemá adresář".to_owned()))?;
        let tmp = dir.join(".project-eden.update");
        std::fs::copy(staged, &tmp)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp, target)?;
        Ok(())
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Jednorázová kontrola po spuštění serveru (volá main).
/// Za běhu se periodicky nekontroluje – další kontrolu si může
/// admin vyžádat ručně z dashboardu. Režim `off` nekontroluje vůbec.
pub fn spawn_startup_check(state: AppState) {
    let mode = state.config.auto_update;
    if mode == AutoUpdateMode::Off {
        tracing::info!("autoupdater vypnutý (auto_update = off)");
        return;
    }
    tracing::info!(
        mode = mode.as_str(),
        channel = state.config.update_channel.as_str(),
        repo = UPDATE_REPO,
        "autoupdater zapnutý, kontrola proběhne po startu"
    );
    tokio::spawn(async move {
        // Krátká prodleva, ať kontrola nebrzdí rozjezd serveru.
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        check(&state, true).await;
    });
}

/// Sdílený odkaz na stav updateru pro AppState.
pub type SharedUpdater = Arc<UpdaterState>;

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn version_comparison_semver_prerelease() {
        assert!(v("0.1.0-alpha.3") < v("0.1.0"));
        assert!(v("0.1.0-alpha.10") > v("0.1.0-alpha.9"));
        assert!(v("0.1.0-alpha.3") < v("0.1.0-alpha.4"));
        assert!(v("v0.2.0") > v("0.1.9"));
        assert!(v("1.0.0-rc.1") < v("1.0.0"));
        assert!(v("1.0.0-alpha") < v("1.0.0-alpha.1"));
        assert!(v("1.0.0-alpha.1") < v("1.0.0-alpha.beta"));
        assert_eq!(v("0.1.0+build5"), v("0.1.0"));
        assert!(Version::parse("nesmysl").is_none());
        assert!(Version::parse("1.2.3.4").is_none());
    }

    fn release(tag: &str, prerelease: bool, assets: &[&str]) -> GithubRelease {
        GithubRelease {
            tag_name: tag.to_owned(),
            prerelease,
            draft: false,
            html_url: format!("https://example.invalid/{tag}"),
            assets: assets
                .iter()
                .map(|name| GithubAsset {
                    name: (*name).to_owned(),
                    url: format!("https://api.example.invalid/{name}"),
                    size: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn select_update_respects_channel() {
        let releases = vec![
            release(
                "v0.1.0-alpha.4",
                true,
                &[
                    "GameServer-Reborn-v0.1.0-alpha.4-ubuntu-x64.tar.gz",
                    "SHA256SUMS.txt",
                ],
            ),
            release(
                "v0.1.0",
                false,
                &[
                    "GameServer-Reborn-v0.1.0-ubuntu-x64.tar.gz",
                    "SHA256SUMS.txt",
                ],
            ),
            release(
                "v0.2.0-alpha.1",
                true,
                &["GameServer-Reborn-v0.2.0-alpha.1-ubuntu-x64.tar.gz"],
            ),
        ];
        let current = v("0.1.0-alpha.3");
        // Stable kanál: alpha přeskočí, nabídne 0.1.0.
        let stable = select_update(
            &releases,
            UpdateChannel::Stable,
            &current,
            "ubuntu-x64.tar.gz",
        )
        .unwrap();
        assert_eq!(stable.version, "0.1.0");
        assert!(!stable.prerelease);
        assert!(stable.checksums_url.is_some());
        // Alpha kanál: nejnovější vůbec (0.2.0-alpha.1 > 0.1.0).
        let alpha = select_update(
            &releases,
            UpdateChannel::Alpha,
            &current,
            "ubuntu-x64.tar.gz",
        )
        .unwrap();
        assert_eq!(alpha.version, "0.2.0-alpha.1");
        assert!(alpha.prerelease);
        // Aktuální verze je nejnovější → nic.
        assert!(
            select_update(
                &releases,
                UpdateChannel::Alpha,
                &v("0.2.0-alpha.1"),
                "ubuntu-x64.tar.gz"
            )
            .is_none()
        );
        // Chybějící asset pro OS → release se přeskočí.
        assert!(
            select_update(&releases, UpdateChannel::Alpha, &current, "windows-x64.zip").is_none()
        );
    }

    #[test]
    fn select_update_skips_drafts_and_garbage_tags() {
        let mut draft = release(
            "v9.9.9",
            false,
            &["GameServer-Reborn-v9.9.9-ubuntu-x64.tar.gz"],
        );
        draft.draft = true;
        let garbage = release("release-2026", false, &["x-ubuntu-x64.tar.gz"]);
        assert!(
            select_update(
                &[draft, garbage],
                UpdateChannel::Alpha,
                &v("0.1.0"),
                "ubuntu-x64.tar.gz"
            )
            .is_none()
        );
    }

    #[test]
    fn github_release_fixture_json() {
        // Zkrácený tvar odpovědi GitHub API.
        let json = r#"[{
            "tag_name": "v0.1.0-alpha.4",
            "prerelease": true,
            "draft": false,
            "html_url": "https://github.com/x/y/releases/tag/v0.1.0-alpha.4",
            "assets": [
                {"name": "GameServer-Reborn-v0.1.0-alpha.4-windows-x64.zip",
                 "url": "https://api.github.com/repos/x/y/releases/assets/1", "size": 10},
                {"name": "GameServer-Reborn-v0.1.0-alpha.4-ubuntu-x64.tar.gz",
                 "url": "https://api.github.com/repos/x/y/releases/assets/2", "size": 10},
                {"name": "SHA256SUMS.txt",
                 "url": "https://api.github.com/repos/x/y/releases/assets/3", "size": 10}
            ]
        }]"#;
        let releases: Vec<GithubRelease> = serde_json::from_str(json).unwrap();
        let update = select_update(
            &releases,
            UpdateChannel::Alpha,
            &v("0.1.0-alpha.3"),
            "ubuntu-x64.tar.gz",
        )
        .unwrap();
        assert_eq!(
            update.asset_name,
            "GameServer-Reborn-v0.1.0-alpha.4-ubuntu-x64.tar.gz"
        );
        assert_eq!(
            update.checksums_url.as_deref(),
            Some("https://api.github.com/repos/x/y/releases/assets/3")
        );
    }

    #[test]
    fn sha256sums_parsing_and_checksum() {
        let data = b"hello donut";
        let hash = sha256_hex(data);
        let text = format!(
            "{hash}  GameServer-Reborn-v1-ubuntu-x64.tar.gz\n\
             {} *GameServer-Reborn-v1-windows-x64.zip\n\
             nesmyslny radek\n",
            "a".repeat(64)
        );
        let parsed = parse_sha256sums(&text);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, hash);
        assert_eq!(parsed[0].1, "GameServer-Reborn-v1-ubuntu-x64.tar.gz");
        assert_eq!(parsed[1].1, "GameServer-Reborn-v1-windows-x64.zip");
        // Známý vektor: SHA256("abc").
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn wanted_binaries_include_server_and_launcher() {
        // Server a launcher musí mít odlišné názvy i bez ohledu na
        // velikost písmen, jinak se na Windows přepíšou.
        let wanted = wanted_binaries();
        if cfg!(windows) {
            assert!(wanted.contains(&"project-eden-server.exe"));
            assert!(wanted.contains(&"Project-Eden.exe"));
        } else {
            assert!(wanted.contains(&"project-eden-server"));
        }
        for (i, a) in wanted.iter().enumerate() {
            for b in &wanted[i + 1..] {
                if a.eq_ignore_ascii_case(b) {
                    // Jediná povolená kolize je starý název serveru
                    // s launcherem; extract_binaries ji řeší přeskočením.
                    assert_eq!(
                        [*a, *b].map(str::to_ascii_lowercase),
                        ["project-eden.exe", "project-eden.exe"]
                    );
                }
            }
        }
    }

    #[test]
    fn extract_binaries_from_zip_ignores_traversal() {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            use std::io::Write;
            zip.start_file("../../gameserver-reborn", options).unwrap();
            zip.write_all(b"fake-binary").unwrap();
            zip.start_file("README.md", options).unwrap();
            zip.write_all(b"readme").unwrap();
            zip.finish().unwrap();
        }
        let dir = std::env::temp_dir().join(format!("gsr-upd-{}", uuid::Uuid::new_v4()));
        // Na Windows se hledá .exe, test extrakce je pro unixový název.
        #[cfg(not(windows))]
        {
            let extracted =
                extract_binaries(cursor.get_ref(), "balicek-windows-x64.zip", &dir).unwrap();
            assert_eq!(extracted.len(), 1);
            assert_eq!(
                std::fs::read(&extracted[0]).unwrap(),
                b"fake-binary".to_vec()
            );
            assert!(extracted[0].starts_with(&dir));
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
