//! Zálohy mimo server: volitelný upload kopie zálohy na WebDAV
//! a e-mailové upozornění při selhání zálohy.
//!
//! Výchozí stav je vypnuto (`backup_remote_type = "off"`,
//! `backup_alert_email = ""`), chování je pak jako dosud.
//! Upload běží asynchronně a best-effort až po vytvoření
//! lokální zálohy: jeho selhání lokální zálohu nemaže, server
//! neshodí a nic neblokuje – jen se zaloguje, zapíše do audit
//! logu a případně pošle upozornění e-mailem (když je nastavený
//! příjemce a zapnuté SMTP).
//!
//! SFTP se záměrně nepodporuje: znamenalo by novou těžkou
//! závislost (SSH klient) a správu ověřování host klíčů
//! (known_hosts), což je pro zálohy rizikovější než WebDAV
//! přes stávající reqwest. WebDAV umí Nextcloud/ownCloud,
//! Synology, Hetzner Storage Box i většina NAS/cloudů.

use std::path::Path;
use std::time::Duration;

use crate::app::AppState;
use crate::config::{BackupRemoteType, Config};
use crate::routes::common::now_secs;

#[derive(Debug, thiserror::Error)]
pub enum BackupRemoteError {
    #[error("neplatná konfigurace vzdálených záloh: {0}")]
    InvalidConfig(String),
    #[error("lokální soubor zálohy {0} neexistuje")]
    MissingFile(String),
    #[error("čtení lokální zálohy selhalo: {0}")]
    Io(#[from] std::io::Error),
    #[error("WebDAV upload souboru {file} selhal: HTTP {status}")]
    HttpStatus { file: String, status: u16 },
    #[error("WebDAV upload selhal: {0}")]
    Network(String),
}

/// Po vytvoření lokální zálohy naplánuje její upload mimo
/// server (pokud je zapnutý). Volá se z plánovače, dashboardu
/// i autoupdateru; nikdy neblokuje ani nevrací chybu volajícímu.
/// Interní `pre-restore` záloha se nenahrává (vzniká uvnitř
/// obnovy pod maintenance zámkem).
pub fn spawn_after_backup_created(state: &AppState, actor: &str, role: &str, backup_name: &str) {
    if state.config.backup_remote_type == BackupRemoteType::Off {
        return;
    }
    let state = state.clone();
    let actor = actor.to_owned();
    let role = role.to_owned();
    let backup_name = backup_name.to_owned();
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::error!(
            backup = %backup_name,
            "upload zálohy mimo server nelze naplánovat (chybí tokio runtime)"
        );
        return;
    };
    handle.spawn(async move {
        match upload_backup(&state.config, state.backups.backup_dir(), &backup_name).await {
            Ok(uploaded) => {
                tracing::info!(
                    backup = %backup_name,
                    files = uploaded.len(),
                    "záloha nahrána mimo server (WebDAV)"
                );
                metrics::counter!("backup_remote_uploads_total", "result" => "ok").increment(1);
                audit(
                    &state,
                    &actor,
                    &role,
                    "backup_remote_upload",
                    &format!(
                        "name={backup_name} type=webdav files={}",
                        uploaded.join(",")
                    ),
                );
            }
            Err(err) => {
                tracing::error!(
                    backup = %backup_name,
                    %err,
                    "upload zálohy mimo server selhal (lokální záloha zůstává)"
                );
                metrics::counter!("backup_remote_uploads_total", "result" => "error").increment(1);
                audit(
                    &state,
                    &actor,
                    &role,
                    "backup_remote_upload_failed",
                    &format!("name={backup_name} type=webdav error={err}"),
                );
                crate::email::send_backup_failure_alert(
                    &state.config,
                    "upload mimo server",
                    &format!(
                        "Lokální záloha {backup_name} byla vytvořena, ale její \
                         upload mimo server selhal: {err}"
                    ),
                )
                .await;
            }
        }
    });
}

/// Selhání vytvoření lokální zálohy: audit + (pokud je
/// nastavený příjemce a SMTP) e-mailové upozornění. Volá se
/// z plánovače, dashboardu i autoupdateru; nikdy neblokuje
/// déle než zápis do auditu.
pub fn report_backup_failure(
    state: &AppState,
    actor: &str,
    role: &str,
    context: &str,
    error: &str,
) {
    audit(
        state,
        actor,
        role,
        "backup_failed",
        &format!("context={context} error={error}"),
    );
    if !state.config.use_smtp || state.config.backup_alert_email.trim().is_empty() {
        return;
    }
    let config = state.config.clone();
    let context = context.to_owned();
    let detail = format!("Vytvoření lokální zálohy selhalo: {error}");
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(async move {
                crate::email::send_backup_failure_alert(&config, &context, &detail).await;
            });
        }
        Err(_) => {
            tracing::error!("upozornění na selhání zálohy nelze naplánovat (chybí tokio runtime)");
        }
    }
}

fn audit(state: &AppState, actor: &str, role: &str, action: &str, detail: &str) {
    if let Err(err) = state
        .db
        .insert_audit_log(actor, role, action, detail, now_secs())
    {
        tracing::error!(%err, action, "zápis do audit logu selhal");
    }
}

/// Nahraje `.zip` (a `.json` metadata, pokud existují) zálohy
/// `name` z `backup_dir` na WebDAV dle konfigurace. Vrací názvy
/// nahraných souborů. Heslo se nikdy neloguje ani nedostane do
/// URL (jen hlavička Basic auth) a chyby sítě se hlásí bez URL.
pub async fn upload_backup(
    config: &Config,
    backup_dir: &Path,
    name: &str,
) -> Result<Vec<String>, BackupRemoteError> {
    if config.backup_remote_type != BackupRemoteType::Webdav {
        return Err(BackupRemoteError::InvalidConfig(
            "backup_remote_type není \"webdav\"".to_owned(),
        ));
    }
    crate::backup::validate_backup_name(name)
        .map_err(|err| BackupRemoteError::InvalidConfig(err.to_string()))?;

    let zip_name = format!("{name}.zip");
    let json_name = format!("{name}.json");
    let zip_path = backup_dir.join(&zip_name);
    if !zip_path.is_file() {
        return Err(BackupRemoteError::MissingFile(zip_name));
    }
    let mut files = vec![zip_name];
    if backup_dir.join(&json_name).is_file() {
        files.push(json_name);
    }

    // URL všech souborů ověříme předem, ať chybná konfigurace
    // neskončí polovičním uploadem.
    let urls: Vec<reqwest::Url> = files
        .iter()
        .map(|file| {
            remote_file_url(
                &config.backup_remote_url,
                &config.backup_remote_directory,
                file,
            )
        })
        .collect::<Result<_, _>>()?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        // Velká záloha přes pomalou linku smí trvat; upload běží
        // na pozadí a nic neblokuje.
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|err| BackupRemoteError::Network(err.without_url().to_string()))?;

    ensure_remote_directory(&client, config).await;

    let mut uploaded = Vec::new();
    for (file, url) in files.iter().zip(urls) {
        // Soubor se čte do paměti (zálohy herních dat bývají
        // jednotky až desítky MB); streamování by vyžadovalo
        // další reqwest feature a závislost.
        let body = tokio::fs::read(backup_dir.join(file)).await?;
        let mut request = client
            .put(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                if file.ends_with(".json") {
                    "application/json"
                } else {
                    "application/zip"
                },
            )
            .body(body);
        if !config.backup_remote_user.is_empty() {
            request = request.basic_auth(
                &config.backup_remote_user,
                Some(&config.backup_remote_password),
            );
        }
        let response = request
            .send()
            .await
            .map_err(|err| BackupRemoteError::Network(err.without_url().to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(BackupRemoteError::HttpStatus {
                file: file.clone(),
                status: status.as_u16(),
            });
        }
        uploaded.push(file.clone());
    }
    Ok(uploaded)
}

/// Best-effort vytvoření vzdáleného adresáře (MKCOL pro každý
/// segment). Chyby se ignorují: adresář už může existovat
/// (405) nebo ho server nemusí umět vytvořit – rozhodující je
/// až PUT, jehož chyba se hlásí normálně.
async fn ensure_remote_directory(client: &reqwest::Client, config: &Config) {
    let segments = match remote_directory_segments(&config.backup_remote_directory) {
        Ok(segments) => segments,
        Err(_) => return, // Neplatný adresář ohlásí remote_file_url.
    };
    for depth in 1..=segments.len() {
        let Ok(url) = remote_directory_url(&config.backup_remote_url, &segments[..depth].join("/"))
        else {
            return;
        };
        let mut request = client.request(
            reqwest::Method::from_bytes(b"MKCOL").expect("MKCOL je platná metoda"),
            url,
        );
        if !config.backup_remote_user.is_empty() {
            request = request.basic_auth(
                &config.backup_remote_user,
                Some(&config.backup_remote_password),
            );
        }
        match request.send().await {
            Ok(response) => {
                tracing::debug!(
                    status = %response.status(),
                    "WebDAV MKCOL vzdáleného adresáře záloh"
                );
            }
            Err(err) => {
                tracing::debug!(
                    error = %err.without_url(),
                    "WebDAV MKCOL selhal, pokračuji uploadem"
                );
                return;
            }
        }
    }
}

/// Sestaví URL souboru ze základní WebDAV URL, vzdáleného
/// adresáře a názvu souboru. Základ musí být http/https bez přihlašovacích
/// údajů a bez query/fragmentu; adresář nesmí obsahovat `..`.
/// Segmenty se percent-enkódují (mezery, diakritika apod.).
pub fn remote_file_url(
    base_url: &str,
    remote_directory: &str,
    file_name: &str,
) -> Result<reqwest::Url, BackupRemoteError> {
    let base = validated_base_url(base_url)?;
    let mut segments = remote_directory_segments(remote_directory)?;
    segments.push(file_name.to_owned());
    join_url(&base, &segments, false)
}

fn remote_directory_url(
    base_url: &str,
    remote_directory: &str,
) -> Result<reqwest::Url, BackupRemoteError> {
    let base = validated_base_url(base_url)?;
    let segments = remote_directory_segments(remote_directory)?;
    join_url(&base, &segments, true)
}

fn validated_base_url(base_url: &str) -> Result<String, BackupRemoteError> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return Err(BackupRemoteError::InvalidConfig(
            "backup_remote_url je prázdná".to_owned(),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|err| {
        BackupRemoteError::InvalidConfig(format!("backup_remote_url není platná URL: {err}"))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(BackupRemoteError::InvalidConfig(format!(
            "backup_remote_url musí být http/https, ne {:?}",
            parsed.scheme()
        )));
    }
    if parsed.host_str().is_none() {
        return Err(BackupRemoteError::InvalidConfig(
            "backup_remote_url nemá hostitele".to_owned(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(BackupRemoteError::InvalidConfig(
            "backup_remote_url nesmí obsahovat přihlašovací údaje; \
             použij backup_remote_user/backup_remote_password"
                .to_owned(),
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(BackupRemoteError::InvalidConfig(
            "backup_remote_url nesmí obsahovat query ani fragment".to_owned(),
        ));
    }
    Ok(trimmed.trim_end_matches('/').to_owned())
}

/// Rozdělí vzdálený adresář na segmenty. Úvodní/koncové lomítko
/// a `.` se ignorují (adresář je vždy relativní k základní
/// URL), `..` je zakázané.
fn remote_directory_segments(remote_directory: &str) -> Result<Vec<String>, BackupRemoteError> {
    let mut segments = Vec::new();
    for segment in remote_directory.trim().split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                return Err(BackupRemoteError::InvalidConfig(
                    "backup_remote_directory nesmí obsahovat \"..\"".to_owned(),
                ));
            }
            other => segments.push(other.to_owned()),
        }
    }
    Ok(segments)
}

fn join_url(
    base: &str,
    segments: &[String],
    trailing_slash: bool,
) -> Result<reqwest::Url, BackupRemoteError> {
    let mut url = base.to_owned();
    for segment in segments {
        url.push('/');
        url.push_str(&percent_encode_segment(segment));
    }
    if trailing_slash {
        url.push('/');
    }
    reqwest::Url::parse(&url).map_err(|err| {
        BackupRemoteError::InvalidConfig(format!("sestavená WebDAV URL není platná: {err}"))
    })
}

/// Percent-enkódování jednoho segmentu cesty: nechá jen
/// unreserved znaky (A–Z a–z 0–9 - . _ ~), zbytek zakóduje.
fn percent_encode_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[test]
    fn remote_url_joins_and_encodes() {
        let url = remote_file_url(
            "https://cloud.example.com/remote.php/dav/files/user/",
            "zálohy serveru/2026",
            "backup_2026_manual.zip",
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://cloud.example.com/remote.php/dav/files/user/\
             z%C3%A1lohy%20serveru/2026/backup_2026_manual.zip"
        );
        // Prázdný adresář = přímo do základní URL, lomítka navíc nevadí.
        let url = remote_file_url("https://example.com/dav///", "/./", "a.zip").unwrap();
        assert_eq!(url.as_str(), "https://example.com/dav/a.zip");
        // http je povolené (lokální NAS), https je doporučené v README.
        assert!(remote_file_url("http://192.168.1.10:5005/dav", "b", "a.zip").is_ok());
    }

    #[test]
    fn remote_url_rejects_unsafe_config() {
        for (base, dir) in [
            ("", "backups"),
            ("ftp://example.com/dav", "backups"),
            ("https://user:pass@example.com/dav", "backups"),
            ("https://example.com/dav?token=1", "backups"),
            ("https://example.com/dav#frag", "backups"),
            ("not a url", "backups"),
            ("https://example.com/dav", "../escape"),
            ("https://example.com/dav", "a/../../escape"),
        ] {
            assert!(
                remote_file_url(base, dir, "a.zip").is_err(),
                "base={base:?} dir={dir:?} měla být odmítnuta"
            );
        }
    }

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        method: String,
        path: String,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    /// Minimální mock WebDAV server: zaznamená requesty a na
    /// PUT odpoví `put_status`, na MKCOL 201.
    async fn mock_webdav(
        put_status: u16,
    ) -> (
        String,
        Arc<Mutex<Vec<RecordedRequest>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    // Hlavičky, pak tělo podle Content-Length.
                    let header_end = loop {
                        let read = socket.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                        if let Some(pos) =
                            buffer.windows(4).position(|window| window == b"\r\n\r\n")
                        {
                            break pos + 4;
                        }
                    };
                    let header_text = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
                    let mut lines = header_text.lines();
                    let request_line = lines.next().unwrap_or_default().to_owned();
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let path = parts.next().unwrap_or_default().to_owned();
                    let mut headers = HashMap::new();
                    for line in lines {
                        if let Some((name, value)) = line.split_once(':') {
                            headers
                                .insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
                        }
                    }
                    let content_length: usize = headers
                        .get("content-length")
                        .and_then(|value| value.parse().ok())
                        .unwrap_or(0);
                    let mut body = buffer[header_end..].to_vec();
                    while body.len() < content_length {
                        let read = socket.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            break;
                        }
                        body.extend_from_slice(&chunk[..read]);
                    }
                    body.truncate(content_length);
                    recorded.lock().unwrap().push(RecordedRequest {
                        method: method.clone(),
                        path,
                        headers,
                        body,
                    });
                    let status = if method == "MKCOL" { 201 } else { put_status };
                    let response = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    socket.write_all(response.as_bytes()).await.ok();
                });
            }
        });
        (format!("http://{addr}/dav"), requests, handle)
    }

    fn webdav_config(base_url: &str) -> Config {
        Config {
            backup_remote_type: BackupRemoteType::Webdav,
            backup_remote_url: base_url.to_owned(),
            backup_remote_user: "homer".to_owned(),
            backup_remote_password: "s3cret".to_owned(),
            backup_remote_directory: "gsr-backups".to_owned(),
            ..Config::default()
        }
    }

    fn backup_fixture() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-remote-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("backup_test_manual.zip"), b"zip-bytes").unwrap();
        std::fs::write(dir.join("backup_test_manual.json"), b"{\"name\":\"x\"}").unwrap();
        dir
    }

    #[tokio::test]
    async fn upload_puts_zip_and_json_with_basic_auth() {
        let (base_url, requests, server) = mock_webdav(201).await;
        let dir = backup_fixture();
        let uploaded = upload_backup(&webdav_config(&base_url), &dir, "backup_test_manual")
            .await
            .unwrap();
        assert_eq!(
            uploaded,
            ["backup_test_manual.zip", "backup_test_manual.json"]
        );

        let requests = requests.lock().unwrap().clone();
        server.abort();
        let methods: Vec<(&str, &str)> = requests
            .iter()
            .map(|r| (r.method.as_str(), r.path.as_str()))
            .collect();
        assert_eq!(
            methods,
            [
                ("MKCOL", "/dav/gsr-backups/"),
                ("PUT", "/dav/gsr-backups/backup_test_manual.zip"),
                ("PUT", "/dav/gsr-backups/backup_test_manual.json"),
            ]
        );
        // Basic auth homer:s3cret, tělo je obsah lokálního souboru.
        assert_eq!(
            requests[1].headers.get("authorization").map(String::as_str),
            Some("Basic aG9tZXI6czNjcmV0")
        );
        assert_eq!(requests[1].body, b"zip-bytes");
        assert_eq!(requests[2].body, b"{\"name\":\"x\"}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn upload_failure_keeps_local_backup() {
        let (base_url, _requests, server) = mock_webdav(401).await;
        let dir = backup_fixture();
        let err = upload_backup(&webdav_config(&base_url), &dir, "backup_test_manual")
            .await
            .unwrap_err();
        server.abort();
        assert!(
            matches!(err, BackupRemoteError::HttpStatus { status: 401, .. }),
            "{err}"
        );
        // Heslo ani URL se v chybě neobjeví, lokální záloha zůstává.
        assert!(!err.to_string().contains("s3cret"));
        assert!(dir.join("backup_test_manual.zip").is_file());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn upload_rejects_off_and_missing_file() {
        let dir = backup_fixture();
        let off = Config::default();
        assert!(
            upload_backup(&off, &dir, "backup_test_manual")
                .await
                .is_err()
        );
        let config = webdav_config("https://example.com/dav");
        assert!(matches!(
            upload_backup(&config, &dir, "backup_missing").await,
            Err(BackupRemoteError::MissingFile(_))
        ));
        assert!(upload_backup(&config, &dir, "../evil").await.is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
