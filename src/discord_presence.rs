//! Volitelný Discord Rich Presence přes lokální Discord IPC.
//!
//! Když je zapnutý (`discord_presence_enabled = true`), server
//! se připojí k lokálně běžícímu Discord klientovi
//! (unix socket `discord-ipc-0..9`, na Windows named pipe
//! `\\.\pipe\discord-ipc-N`) a nastaví aktivitu: `details` =
//! `discord_presence_text`, `state` = počet online hráčů a verze
//! serveru. Aktualizuje se každých 30 s a při změně počtu hráčů.
//!
//! Protokol (framing: opcode u32 LE + délka u32 LE + JSON) je
//! implementovaný ručně, bez nové závislosti. Vše běží v pozadí
//! a best-effort: neběžící Discord, špatné app ID ani jiná chyba
//! server nikdy neshodí ani nezpomalí – jen se zaloguje (bez
//! spamu) a připojení se zkouší znovu s rostoucím odstupem.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::app::AppState;

/// Výchozí text aktivity (`details`), když config nic neříká.
pub const DEFAULT_PRESENCE_TEXT: &str = "Hosting Project Eden TSTO server by Avariss";

/// ID oficiální Discord aplikace projektu Project Eden. Je to
/// výchozí hodnota `discord_app_id`, takže provozovatel nemusí
/// zakládat vlastní aplikaci na Discord Developer Portal;
/// v konfiguraci jde přepsat vlastním ID (prázdné = presence
/// se nenastaví). ID aplikace není tajemství – Discord ho
/// ukazuje každému, kdo aktivitu vidí.
pub const DEFAULT_APP_ID: &str = "1585536383026466908";

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

/// Periodická aktualizace aktivity; změna počtu hráčů se
/// kontroluje častěji (viz [`PLAYER_CHECK_INTERVAL`]).
const UPDATE_INTERVAL: Duration = Duration::from_secs(30);
const PLAYER_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const RECONNECT_MIN: Duration = Duration::from_secs(5);
const RECONNECT_MAX: Duration = Duration::from_secs(300);
/// Horní mez velikosti jednoho IPC rámce (ochrana před nesmyslnou
/// délkou v hlavičce); reálné odpovědi Discordu jsou pár KiB.
const MAX_FRAME_LEN: usize = 1024 * 1024;
/// Discord limituje `details`/`state` na 128 znaků.
const MAX_TEXT_CHARS: usize = 128;

trait IpcStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> IpcStream for T {}

/// Spustí pozadí Rich Presence, pokud je zapnuté. Vypnuté (výchozí)
/// nedělá vůbec nic; zapnuté bez platného app ID jen jednou
/// upozorní v logu a skončí.
pub fn spawn(state: AppState) {
    if !state.config.discord_presence_enabled {
        return;
    }
    let app_id = state.config.discord_app_id.trim().to_owned();
    if !is_valid_app_id(&app_id) {
        tracing::warn!(
            "Discord Rich Presence je zapnutý, ale discord_app_id chybí nebo není platné \
             (číselné ID aplikace z Discord Developer Portal) – presence se nenastaví"
        );
        return;
    }
    tokio::spawn(run(state, app_id));
}

/// App ID je snowflake: jen číslice, rozumná délka.
fn is_valid_app_id(app_id: &str) -> bool {
    (5..=25).contains(&app_id.len()) && app_id.bytes().all(|b| b.is_ascii_digit())
}

async fn run(state: AppState, app_id: String) {
    let started_unix = unix_now();
    let mut backoff = RECONNECT_MIN;
    let mut last_logged_error: Option<String> = None;
    loop {
        match session(&state, &app_id, started_unix).await {
            Ok(()) => {
                // Spojení doběhlo čistě (Discord se zavřel apod.).
                backoff = RECONNECT_MIN;
                last_logged_error = None;
            }
            Err(err) => {
                let message = err.to_string();
                // Bez spamu: stejná chyba (typicky „Discord neběží“)
                // se varovně loguje jen poprvé, dál jen na debug.
                if last_logged_error.as_deref() == Some(message.as_str()) {
                    tracing::debug!(%err, "Discord Rich Presence dál nedostupný");
                } else {
                    tracing::warn!(
                        %err,
                        "Discord Rich Presence nedostupný (běží Discord klient?) – \
                         server běží dál, zkusím to znovu"
                    );
                    last_logged_error = Some(message);
                }
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(RECONNECT_MAX);
    }
}

/// Jedno připojení k Discordu: handshake, nastavení aktivity a
/// aktualizace, dokud spojení žije. Chyba = odpojeno, volající
/// se po odstupu připojí znovu.
async fn session(state: &AppState, app_id: &str, started_unix: u64) -> anyhow::Result<()> {
    let stream = connect().await?;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (frame_tx, mut frame_rx) = tokio::sync::mpsc::channel::<Result<(u32, Value), String>>(16);
    let reader_task = tokio::spawn(async move {
        loop {
            match read_frame(&mut reader).await {
                Ok(frame) => {
                    if frame_tx.send(Ok(frame)).await.is_err() {
                        return;
                    }
                }
                Err(err) => {
                    let _ = frame_tx.send(Err(err.to_string())).await;
                    return;
                }
            }
        }
    });
    let result = session_inner(state, app_id, started_unix, &mut writer, &mut frame_rx).await;
    reader_task.abort();
    result
}

async fn session_inner(
    state: &AppState,
    app_id: &str,
    started_unix: u64,
    writer: &mut (impl AsyncWrite + Unpin),
    frame_rx: &mut tokio::sync::mpsc::Receiver<Result<(u32, Value), String>>,
) -> anyhow::Result<()> {
    write_frame(writer, OP_HANDSHAKE, &handshake_payload(app_id)).await?;
    // Handshake odpověď: FRAME s evt=READY, nebo CLOSE s chybou
    // (typicky neplatné app ID).
    let ready = tokio::time::timeout(HANDSHAKE_TIMEOUT, frame_rx.recv())
        .await
        .map_err(|_| anyhow::anyhow!("Discord IPC handshake vypršel"))?
        .ok_or_else(|| anyhow::anyhow!("Discord IPC spojení se zavřelo při handshaku"))?
        .map_err(anyhow::Error::msg)?;
    check_handshake_response(ready.0, &ready.1)?;
    tracing::info!("Discord Rich Presence připojen");

    let mut last_players: Option<usize> = None;
    let mut last_sent = tokio::time::Instant::now() - UPDATE_INTERVAL;
    loop {
        let players = state.sessions.active_player_count();
        if last_players != Some(players) || last_sent.elapsed() >= UPDATE_INTERVAL {
            let payload = set_activity_payload(
                std::process::id(),
                &state.config.discord_presence_text,
                players,
                env!("CARGO_PKG_VERSION"),
                started_unix,
                &uuid::Uuid::new_v4().to_string(),
            );
            write_frame(writer, OP_FRAME, &payload).await?;
            last_players = Some(players);
            last_sent = tokio::time::Instant::now();
        }
        match tokio::time::timeout(PLAYER_CHECK_INTERVAL, frame_rx.recv()).await {
            // Klid: žádná zpráva, jen znovu zkontrolovat hráče.
            Err(_) => {}
            Ok(None) => anyhow::bail!("Discord IPC spojení se zavřelo"),
            Ok(Some(Err(err))) => anyhow::bail!("{err}"),
            Ok(Some(Ok((OP_PING, payload)))) => {
                write_frame(writer, OP_PONG, &payload).await?;
            }
            Ok(Some(Ok((OP_CLOSE, payload)))) => {
                anyhow::bail!("Discord IPC uzavřel spojení: {}", error_message(&payload));
            }
            Ok(Some(Ok((_, payload)))) => {
                // Odpověď na SET_ACTIVITY; chyba (špatné app ID,
                // neplatná aktivita) se jen zaloguje, spojení
                // necháváme žít a další aktualizace to zkusí znovu.
                if payload.get("evt").and_then(Value::as_str) == Some("ERROR") {
                    tracing::warn!(
                        error = %error_message(&payload),
                        "Discord odmítl nastavit Rich Presence aktivitu"
                    );
                }
            }
        }
    }
}

fn check_handshake_response(opcode: u32, payload: &Value) -> anyhow::Result<()> {
    if opcode == OP_CLOSE {
        anyhow::bail!(
            "Discord IPC odmítl handshake (zkontroluj discord_app_id): {}",
            error_message(payload)
        );
    }
    if payload.get("evt").and_then(Value::as_str) == Some("ERROR") {
        anyhow::bail!(
            "Discord IPC odmítl handshake (zkontroluj discord_app_id): {}",
            error_message(payload)
        );
    }
    Ok(())
}

fn error_message(payload: &Value) -> String {
    payload
        .pointer("/data/message")
        .and_then(Value::as_str)
        .or_else(|| payload.get("message").and_then(Value::as_str))
        .unwrap_or("neznámá chyba")
        .to_owned()
}

fn handshake_payload(app_id: &str) -> Value {
    json!({ "v": 1, "client_id": app_id })
}

fn set_activity_payload(
    pid: u32,
    text: &str,
    players: usize,
    version: &str,
    started_unix: u64,
    nonce: &str,
) -> Value {
    json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": {
                "details": presence_details(text),
                "state": presence_state(players, version),
                "timestamps": { "start": started_unix },
                "instance": true,
            },
        },
        "nonce": nonce,
    })
}

/// `details`: konfigurovaný text; prázdný = výchozí. Oříznutý
/// na limit Discordu (128 znaků, ne bajtů).
fn presence_details(text: &str) -> String {
    let text = text.trim();
    let text = if text.is_empty() {
        DEFAULT_PRESENCE_TEXT
    } else {
        text
    };
    truncate_chars(text, MAX_TEXT_CHARS)
}

/// `state`: počet online hráčů (české skloňování) a verze.
fn presence_state(players: usize, version: &str) -> String {
    let noun = match players {
        1 => "hráč",
        2..=4 => "hráči",
        _ => "hráčů",
    };
    truncate_chars(
        &format!("{players} {noun} online · verze {version}"),
        MAX_TEXT_CHARS,
    )
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Jeden rámec: opcode (u32 LE) + délka payloadu (u32 LE) + JSON.
fn encode_frame(opcode: u32, payload: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(payload).expect("JSON payload je vždy serializovatelný");
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    frame
}

async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    opcode: u32,
    payload: &Value,
) -> anyhow::Result<()> {
    writer.write_all(&encode_frame(opcode, payload)).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<(u32, Value)> {
    let mut header = [0u8; 8];
    reader.read_exact(&mut header).await?;
    let opcode = u32::from_le_bytes(header[0..4].try_into().expect("4 bajty"));
    let len = u32::from_le_bytes(header[4..8].try_into().expect("4 bajty")) as usize;
    if len > MAX_FRAME_LEN {
        anyhow::bail!("Discord IPC rámec je příliš velký ({len} bajtů)");
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|err| anyhow::anyhow!("neplatný JSON z Discord IPC: {err}"))?;
    Ok((opcode, payload))
}

/// Kandidáti na IPC socket: `discord-ipc-0..9` v runtime/tmp
/// adresářích (včetně Flatpak/Snap podadresářů Discordu).
#[cfg(unix)]
fn socket_candidates() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Ok(dir) = std::env::var(var)
            && !dir.is_empty()
            && !dirs.iter().any(|d| d.as_os_str() == dir.as_str())
        {
            dirs.push(std::path::PathBuf::from(dir));
        }
    }
    if dirs.is_empty() {
        dirs.push(std::path::PathBuf::from("/tmp"));
    }
    let mut candidates = Vec::new();
    for dir in &dirs {
        for sub in ["", "app/com.discordapp.Discord", "snap.discord"] {
            for n in 0..10 {
                candidates.push(dir.join(sub).join(format!("discord-ipc-{n}")));
            }
        }
    }
    candidates
}

#[cfg(unix)]
async fn connect() -> anyhow::Result<Box<dyn IpcStream>> {
    let mut last_err: Option<std::io::Error> = None;
    for path in socket_candidates() {
        match tokio::net::UnixStream::connect(&path).await {
            Ok(stream) => return Ok(Box::new(stream)),
            Err(err) => last_err = Some(err),
        }
    }
    Err(anyhow::anyhow!(
        "Discord IPC socket nenalezen ({})",
        last_err.map_or_else(|| "žádný kandidát".to_owned(), |e| e.to_string())
    ))
}

#[cfg(windows)]
async fn connect() -> anyhow::Result<Box<dyn IpcStream>> {
    use tokio::net::windows::named_pipe::ClientOptions;
    let mut last_err: Option<std::io::Error> = None;
    for n in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{n}");
        match ClientOptions::new().open(&path) {
            Ok(stream) => return Ok(Box::new(stream)),
            Err(err) => last_err = Some(err),
        }
    }
    Err(anyhow::anyhow!(
        "Discord IPC named pipe nenalezena ({})",
        last_err.map_or_else(|| "žádný kandidát".to_owned(), |e| e.to_string())
    ))
}

#[cfg(not(any(unix, windows)))]
async fn connect() -> anyhow::Result<Box<dyn IpcStream>> {
    anyhow::bail!("Discord Rich Presence není na této platformě podporovaný")
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_framing_is_little_endian_opcode_and_length() {
        let payload = json!({ "v": 1, "client_id": "123" });
        let frame = encode_frame(OP_HANDSHAKE, &payload);
        let body = serde_json::to_vec(&payload).unwrap();
        assert_eq!(&frame[0..4], &0u32.to_le_bytes());
        assert_eq!(&frame[4..8], &(body.len() as u32).to_le_bytes());
        assert_eq!(&frame[8..], body.as_slice());
    }

    #[tokio::test]
    async fn frame_roundtrip_through_stream() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let payload = set_activity_payload(4242, "text", 3, "0.1.0-alpha.3", 1_700_000_000, "n-1");
        write_frame(&mut client, OP_FRAME, &payload).await.unwrap();
        let (opcode, decoded) = read_frame(&mut server).await.unwrap();
        assert_eq!(opcode, OP_FRAME);
        assert_eq!(decoded, payload);
    }

    #[tokio::test]
    async fn oversized_frame_is_rejected() {
        let (mut client, mut server) = tokio::io::duplex(64);
        let mut header = Vec::new();
        header.extend_from_slice(&OP_FRAME.to_le_bytes());
        header.extend_from_slice(&((MAX_FRAME_LEN + 1) as u32).to_le_bytes());
        client.write_all(&header).await.unwrap();
        assert!(read_frame(&mut server).await.is_err());
    }

    #[test]
    fn handshake_and_activity_json_shape() {
        assert_eq!(
            handshake_payload("123456789012345678"),
            json!({ "v": 1, "client_id": "123456789012345678" })
        );
        let payload = set_activity_payload(
            99,
            DEFAULT_PRESENCE_TEXT,
            1,
            "0.1.0-alpha.3",
            1_700_000_000,
            "nonce-1",
        );
        assert_eq!(payload["cmd"], "SET_ACTIVITY");
        assert_eq!(payload["args"]["pid"], 99);
        assert_eq!(
            payload["args"]["activity"]["details"],
            "Hosting Project Eden TSTO server by Avariss"
        );
        assert_eq!(
            payload["args"]["activity"]["state"],
            "1 hráč online · verze 0.1.0-alpha.3"
        );
        assert_eq!(
            payload["args"]["activity"]["timestamps"]["start"],
            1_700_000_000
        );
        assert_eq!(payload["nonce"], "nonce-1");
    }

    #[test]
    fn state_pluralization_and_details_fallback() {
        assert_eq!(presence_state(0, "1.0"), "0 hráčů online · verze 1.0");
        assert_eq!(presence_state(2, "1.0"), "2 hráči online · verze 1.0");
        assert_eq!(presence_state(5, "1.0"), "5 hráčů online · verze 1.0");
        assert_eq!(presence_details(""), DEFAULT_PRESENCE_TEXT);
        assert_eq!(presence_details("  Můj server  "), "Můj server");
        // Limit je v znacích, ne bajtech (diakritika se nerozbije).
        let long = "á".repeat(200);
        assert_eq!(presence_details(&long).chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn app_id_validation() {
        assert!(is_valid_app_id("123456789012345678"));
        assert!(!is_valid_app_id(""));
        assert!(!is_valid_app_id("abc"));
        assert!(!is_valid_app_id("1234"));
        assert!(!is_valid_app_id("12345678901234567890123456"));
    }

    #[test]
    fn handshake_error_responses_are_rejected() {
        let ready = json!({ "cmd": "DISPATCH", "evt": "READY", "data": {} });
        assert!(check_handshake_response(OP_FRAME, &ready).is_ok());
        let close = json!({ "code": 4000, "message": "Invalid Client ID" });
        let err = check_handshake_response(OP_CLOSE, &close).unwrap_err();
        assert!(err.to_string().contains("Invalid Client ID"));
        let error = json!({ "evt": "ERROR", "data": { "message": "nope" } });
        assert!(check_handshake_response(OP_FRAME, &error).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn socket_candidates_cover_ipc_0_to_9() {
        let candidates = socket_candidates();
        assert!(!candidates.is_empty());
        for n in 0..10 {
            let name = format!("discord-ipc-{n}");
            assert!(
                candidates
                    .iter()
                    .any(|p| p.file_name().is_some_and(|f| f == name.as_str())),
                "chybí kandidát {name}"
            );
        }
    }
}
