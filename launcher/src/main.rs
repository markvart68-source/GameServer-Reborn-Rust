//! Windows spouštěč Project Eden (ikona čokoládového donutu).
//!
//! Chování jako `start-windows.bat`, jen jako `.exe`:
//! 1. Najde `project-eden-server.exe` (nebo starý `gameserver-reborn.exe`) vedle sebe, případně
//!    v `target\release\`. Když chybí, sestaví server přes
//!    `cargo build --release`.
//! 2. Na Windows před spuštěním zajistí pravidlo Windows
//!    Firewallu pro port serveru (přes skrytý příkaz serveru
//!    `--setup-firewall`, případně s jedním UAC dotazem;
//!    odmítnutí start neblokuje, vypnout jde `GSR_NO_FIREWALL=1`).
//! 3. Spustí server ve stejném adresáři (config.toml, data/ …),
//!    počká, až odpovídá na `/health`, otevře dashboard
//!    v prohlížeči a čeká na ukončení. Ctrl+C server korektně
//!    ukončí.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

fn server_candidates(dir: &Path) -> [PathBuf; 5] {
    [
        dir.join("project-eden-server.exe"),
        dir.join("target")
            .join("release")
            .join("project-eden-server.exe"),
        // Starý název serveru. Pozor: vedle launcheru ho hledat nejde –
        // Windows nerozlišuje velikost písmen, takže `project-eden.exe`
        // by našlo samotný launcher `Project-Eden.exe`.
        dir.join("target").join("release").join("project-eden.exe"),
        dir.join("gameserver-reborn.exe"),
        dir.join("target")
            .join("release")
            .join("gameserver-reborn.exe"),
    ]
}

fn find_server(dir: &Path) -> Option<PathBuf> {
    server_candidates(dir).into_iter().find(|p| p.is_file())
}

fn build_server(dir: &Path) -> Result<PathBuf, String> {
    println!(
        "Server zatím není sestavený, sestavuji release verzi (první build může chvíli trvat)…"
    );
    let status = Command::new("cargo")
        .args(["build", "--release"])
        .current_dir(dir)
        .status()
        .map_err(|e| {
            format!(
                "Nepodařilo se spustit cargo ({e}). Nainstaluj Rust toolchain z https://rustup.rs a zkus to znovu."
            )
        })?;
    if !status.success() {
        return Err("Build serveru selhal, viz výpis výše.".to_string());
    }
    find_server(dir)
        .ok_or_else(|| "Build proběhl, ale project-eden-server.exe se nenašel.".to_string())
}

/// Hodnota klíče z config.toml (jednoduché `klíč = hodnota`
/// na řádku, bez sekcí – tak config serveru vypadá).
fn config_value(config: &str, key: &str) -> Option<String> {
    config.lines().find_map(|line| {
        let line = line.trim();
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        let value = value.split('#').next()?.trim().trim_matches('"');
        Some(value.to_owned())
    })
}

/// Port serveru: proměnná LISTEN_PORT, jinak listen_port
/// z config.toml, jinak výchozích 4242. Dřív launcher vždy
/// vnutil 4242 a port nastavený v configu ignoroval.
fn server_port(root: &Path) -> u16 {
    if let Ok(port) = std::env::var("LISTEN_PORT")
        && let Ok(port) = port.parse()
    {
        return port;
    }
    let config = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    config_value(&config, "listen_port")
        .and_then(|value| value.parse().ok())
        .unwrap_or(4242)
}

/// Porty pro pravidlo firewallu: hlavní + HTTPS, když je
/// v configu zapnuté.
#[cfg(target_os = "windows")]
fn firewall_ports(root: &Path, port: u16) -> Vec<u16> {
    let mut ports = vec![port];
    let config = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    if config_value(&config, "https_enabled").as_deref() == Some("true")
        && let Some(https_port) =
            config_value(&config, "https_port").and_then(|value| value.parse::<u16>().ok())
        && https_port != port
    {
        ports.push(https_port);
    }
    ports
}

/// Na Windows zajisti pravidlo firewallu ještě před startem
/// serveru (server to umí přes skrytý příkaz, včetně UAC
/// elevace). Selhání/odmítnutí start neblokuje.
fn setup_firewall(server: &Path, root: &Path, port: u16) {
    #[cfg(target_os = "windows")]
    {
        if std::env::var_os("GSR_NO_FIREWALL").is_some() {
            return;
        }
        let mut command = Command::new(server);
        command.arg("--setup-firewall").current_dir(root);
        for port in firewall_ports(root, port) {
            command.arg(port.to_string());
        }
        match command.status() {
            Ok(status) if status.success() => {}
            _ => eprintln!(
                "Pravidlo Windows Firewallu se nepodařilo nastavit; \
                 server přesto spouštím, port {port} případně povol ručně."
            ),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (server, root, port);
    }
}

/// Odpovídá server na /health? (Ne jen otevřený port.)
fn server_responds(port: u16) -> bool {
    let Ok(mut stream) =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    if stream
        .write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response.starts_with("HTTP/1.1 200") || response.starts_with("HTTP/1.0 200")
}

fn open_dashboard(port: u16) {
    let url = format!("http://localhost:{port}/dashboard");
    // Počkej, až server skutečně odpovídá (dřív fixní 2 s –
    // při pomalém startu/první záloze se otevřela chybová
    // stránka, případně prohlížeč vůbec nenaběhl). Max 30 s.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !server_responds(port) {
        if Instant::now() >= deadline {
            eprintln!(
                "Server na portu {port} do 30 s neodpověděl, dashboard \
                 neotevírám. Až naběhne, otevři {url} ručně."
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    println!("Otevírám dashboard {url} …");
    #[cfg(target_os = "windows")]
    {
        // rundll32 otevře URL ve výchozím prohlížeči bez
        // cmd shellu a jeho uvozovek (cmd /C start "" url
        // přes Command se na Windows chovalo nespolehlivě).
        let opened = Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &url])
            .spawn()
            .is_ok();
        if !opened {
            let _ = Command::new("cmd").args(["/C", "start", "", &url]).spawn();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = Command::new("xdg-open").arg(&url).spawn();
    }
}

fn wait(child: &mut Child) -> ExitCode {
    match child.wait() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(1, 255) as u8),
        Err(e) => {
            eprintln!("Chyba při čekání na server: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe
        .parent()
        .ok_or("Nepodařilo se zjistit adresář spouštěče.")?
        .to_path_buf();
    // Když spouštěč leží v launcher/target/… (vývojový build), hledej
    // server o úroveň výš v kořeni projektu.
    let root = if dir.join("Cargo.toml").is_file() || find_server(&dir).is_some() {
        dir.clone()
    } else if let Some(parent) = dir.ancestors().nth(3) {
        if parent.join("Cargo.toml").is_file() {
            parent.to_path_buf()
        } else {
            dir.clone()
        }
    } else {
        dir.clone()
    };

    let server = match find_server(&root) {
        Some(p) => p,
        None => build_server(&root)?,
    };

    let port = server_port(&root);
    setup_firewall(&server, &root, port);
    println!("Spouštím Project Eden…");
    println!("Dashboard: http://localhost:{port}/dashboard");
    println!("Admin klíč najdeš po prvním startu v config.toml (admin_key).");
    println!("Ukončení: Ctrl+C");

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut child = Command::new(&server)
        .args(&args)
        .current_dir(&root)
        .env("LISTEN_PORT", port.to_string())
        // Firewall už řešil launcher (nebo ho uživatel zakázal),
        // server to nemá dělat podruhé.
        .env("GSR_FIREWALL_DONE", "1")
        .spawn()
        .map_err(|e| format!("Nepodařilo se spustit server {}: {e}", server.display()))?;

    if std::env::var_os("GSR_NO_BROWSER").is_none() {
        std::thread::spawn(move || open_dashboard(port));
    }

    Ok(wait(&mut child))
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            // Při spuštění dvojklikem nech okno otevřené, ať je chyba vidět.
            println!("\nStiskni Enter pro zavření…");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_value_reads_port_and_https() {
        let config = "verbose = true\nlisten_port = 4243 # vlastní\nhttps_enabled = true\nhttps_port = 8443\n";
        assert_eq!(config_value(config, "listen_port").as_deref(), Some("4243"));
        assert_eq!(
            config_value(config, "https_enabled").as_deref(),
            Some("true")
        );
        assert_eq!(config_value(config, "chybi"), None);
    }
}
