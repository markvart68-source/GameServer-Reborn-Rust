//! Windows spouštěč Project Eden (ikona čokoládového donutu).
//!
//! Chování jako `start-windows.bat`, jen jako `.exe`:
//! 1. Najde `project-eden-server.exe` (nebo starý `gameserver-reborn.exe`) vedle sebe, případně
//!    v `target\release\`. Když chybí, sestaví server přes
//!    `cargo build --release`.
//! 2. Spustí server ve stejném adresáři (config.toml, data/ …),
//!    po chvíli otevře dashboard v prohlížeči a čeká na ukončení.
//!    Ctrl+C server korektně ukončí.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::time::Duration;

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

fn open_dashboard(port: &str) {
    let url = format!("http://localhost:{port}/dashboard");
    // Počkej, až server naběhne, a otevři dashboard ve výchozím prohlížeči.
    std::thread::sleep(Duration::from_secs(2));
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", "", &url]).spawn();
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

    let port = std::env::var("LISTEN_PORT").unwrap_or_else(|_| "4242".to_string());
    println!("Spouštím Project Eden…");
    println!("Dashboard: http://localhost:{port}/dashboard");
    println!("Admin klíč najdeš po prvním startu v config.toml (admin_key).");
    println!("Ukončení: Ctrl+C");

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut child = Command::new(&server)
        .args(&args)
        .current_dir(&root)
        .env("LISTEN_PORT", &port)
        .spawn()
        .map_err(|e| format!("Nepodařilo se spustit server {}: {e}", server.display()))?;

    if std::env::var_os("GSR_NO_BROWSER").is_none() {
        let port = port.clone();
        std::thread::spawn(move || open_dashboard(&port));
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
