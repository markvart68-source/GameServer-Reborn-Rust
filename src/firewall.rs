//! Automatické nastavení Windows Firewallu.
//!
//! Při interaktivním spuštění na Windows (dvojklik na launcher
//! nebo přímo na `project-eden-server.exe`) se zkontroluje, zda
//! existuje příchozí TCP pravidlo „Project Eden (<port>)“. Když
//! chybí, přidá se přes `netsh advfirewall`; bez práv správce se
//! server jednou znovu spustí s elevací (UAC dotaz). Odmítnutí
//! UAC ani jiná chyba start serveru neblokuje – jen se zaloguje
//! varování a port si pak musí provozovatel povolit ručně.
//!
//! Když pravidlo existuje, nic se neděje a na nic se neptá,
//! takže opakované starty jsou bez dotazů. Vypnout jde volbou
//! `windows_firewall = false` v configu nebo proměnnou
//! `GSR_NO_FIREWALL=1`. Jako služba (stdin není terminál) se
//! nastavení přeskočí, aby služba nevisela na UAC dotazu.
//! Na Linuxu je celý modul no-op.
//!
//! Launcher pravidlo nastavuje přes skrytý příkaz
//! `project-eden-server --setup-firewall <port>…` ještě před
//! spuštěním serveru a serveru pak přes `GSR_FIREWALL_DONE=1`
//! řekne, ať to nedělá podruhé.

use crate::config::Config;

/// Název pravidla ve Windows Firewallu pro daný port. Port je
/// součástí názvu, aby změna portu v configu vytvořila nové
/// pravidlo místo tichého spoléhání na staré.
pub fn rule_name(port: u16) -> String {
    format!("Project Eden ({port})")
}

/// Argumenty `netsh advfirewall firewall add rule …`.
pub fn netsh_add_args(port: u16) -> Vec<String> {
    vec![
        "advfirewall".to_owned(),
        "firewall".to_owned(),
        "add".to_owned(),
        "rule".to_owned(),
        format!("name={}", rule_name(port)),
        "dir=in".to_owned(),
        "action=allow".to_owned(),
        "protocol=TCP".to_owned(),
        format!("localport={port}"),
        "profile=any".to_owned(),
        "description=Project Eden TSTO server".to_owned(),
    ]
}

/// Escapování pro PowerShell řetězec v jednoduchých uvozovkách
/// (apostrof se zdvojuje).
pub fn ps_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Porty, pro které má pravidlo existovat: hlavní + HTTPS,
/// když je zapnuté.
pub fn ports_for(config: &Config) -> Vec<u16> {
    let mut ports = vec![config.listen_port];
    if config.https_enabled && config.https_port != config.listen_port {
        ports.push(config.https_port);
    }
    ports
}

/// Zajistí pravidla pro dané porty. Vrací true, když všechna
/// existují (nebo se podařilo je přidat). Nikdy nepanikaří a
/// chyby jen vypíše česky na stdout/stderr – volající pokračuje
/// ve startu serveru tak jako tak.
///
/// `elevated` = běžíme už po UAC elevaci (skrytý příkaz
/// `--setup-firewall-elevated`), takže se znovu neelevuje.
#[cfg(target_os = "windows")]
pub fn ensure_rules(ports: &[u16], elevated: bool) -> bool {
    let missing: Vec<u16> = ports
        .iter()
        .copied()
        .filter(|port| !rule_exists(*port))
        .collect();
    if missing.is_empty() {
        return true;
    }
    // Když už běžíme jako správce, netsh projde rovnou bez UAC.
    let still_missing: Vec<u16> = missing
        .into_iter()
        .filter(|port| !add_rule(*port))
        .collect();
    if still_missing.is_empty() {
        for port in ports {
            println!(
                "Windows Firewall: pravidlo „{}“ je nastavené.",
                rule_name(*port)
            );
        }
        return true;
    }
    if elevated {
        eprintln!(
            "Windows Firewall: pravidlo se nepodařilo přidat ani s právy správce. \
             Povol porty {} ručně, jinak se hráči zvenku nepřipojí.",
            still_missing
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        return false;
    }
    println!(
        "Windows Firewall: chybí pravidlo pro port {}. Potvrď prosím dotaz \
         správce (UAC), ať ho můžu přidat – jinak se hráči zvenku nepřipojí.",
        still_missing
            .iter()
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    );
    if elevate_self(&still_missing) && still_missing.iter().all(|port| rule_exists(*port)) {
        for port in &still_missing {
            println!(
                "Windows Firewall: pravidlo „{}“ je nastavené.",
                rule_name(*port)
            );
        }
        true
    } else {
        eprintln!(
            "Windows Firewall: pravidlo nebylo přidáno (dotaz správce byl \
             odmítnut nebo selhal). Server běží dál, ale porty {} povol \
             ručně, jinak se hráči zvenku nepřipojí.",
            still_missing
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
        false
    }
}

#[cfg(not(target_os = "windows"))]
pub fn ensure_rules(_ports: &[u16], _elevated: bool) -> bool {
    // Firewall se automaticky nastavuje jen na Windows.
    true
}

/// Existuje už pravidlo s naším názvem? `netsh … show rule`
/// vrací výpis pravidla; když pravidlo chybí, název ve výstupu
/// není (hláška o nenalezení je lokalizovaná, název ne).
#[cfg(target_os = "windows")]
fn rule_exists(port: u16) -> bool {
    let output = std::process::Command::new("netsh")
        .args([
            "advfirewall",
            "firewall",
            "show",
            "rule",
            &format!("name={}", rule_name(port)),
        ])
        .output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).contains(&rule_name(port)),
        Err(_) => false,
    }
}

/// Přidá pravidlo přes netsh. Bez práv správce selže (vrátí
/// false) a volající zkusí elevaci.
#[cfg(target_os = "windows")]
fn add_rule(port: u16) -> bool {
    std::process::Command::new("netsh")
        .args(netsh_add_args(port))
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// Znovu spustí sám sebe s právy správce (UAC) se skrytým
/// příkazem `--setup-firewall-elevated <port>…` a počká na
/// výsledek. Odmítnutý UAC dotaz = false, žádný pád.
#[cfg(target_os = "windows")]
fn elevate_self(ports: &[u16]) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut arguments = vec!["--setup-firewall-elevated".to_owned()];
    arguments.extend(ports.iter().map(u16::to_string));
    let argument_list = arguments
        .iter()
        .map(|arg| ps_single_quote(arg))
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "$p = Start-Process -FilePath {} -ArgumentList {} -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
        ps_single_quote(&exe.to_string_lossy()),
        argument_list
    );
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Obsluha skrytých příkazů `--setup-firewall[-elevated] <port>…`
/// z příkazové řádky. Když argumenty příkaz obsahují, vrátí
/// exit kód procesu; jinak None a server startuje normálně.
pub fn handle_cli_args(args: &[String]) -> Option<i32> {
    let (elevated, rest) = match args.first().map(String::as_str) {
        Some("--setup-firewall") => (false, &args[1..]),
        Some("--setup-firewall-elevated") => (true, &args[1..]),
        _ => return None,
    };
    let ports: Vec<u16> = rest.iter().filter_map(|arg| arg.parse().ok()).collect();
    let ports = if ports.is_empty() { vec![4242] } else { ports };
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (elevated, &ports);
        println!("Automatické nastavení firewallu funguje jen na Windows.");
        Some(0)
    }
    #[cfg(target_os = "windows")]
    {
        Some(if ensure_rules(&ports, elevated) { 0 } else { 1 })
    }
}

/// Nastavení firewallu při normálním startu serveru (přímé
/// spuštění exe). Přeskočí se, když je vypnuté v configu,
/// launcher už ho udělal (`GSR_FIREWALL_DONE`), uživatel ho
/// zakázal (`GSR_NO_FIREWALL`), nebo neběžíme interaktivně
/// (služba).
///
/// Vrací true, když je firewall pro tento běh vyřešený
/// (nastavený, nebo ho řešil launcher) a volající to má
/// předat případnému restartovanému procesu po aktualizaci
/// jako `GSR_FIREWALL_DONE=1` v jeho prostředí, aby se
/// neptalo znovu. Vlastní prostředí se nemění (set_var je
/// od edice 2024 unsafe a projekt unsafe zakazuje).
pub fn maybe_setup(config: &Config) -> bool {
    if std::env::var_os("GSR_FIREWALL_DONE").is_some() {
        return true;
    }
    if !config.windows_firewall || std::env::var_os("GSR_NO_FIREWALL").is_some() {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        use std::io::IsTerminal;
        if std::io::stdin().is_terminal() {
            let ports = ports_for(config);
            if !ensure_rules(&ports, false) {
                tracing::warn!(
                    "pravidlo Windows Firewallu pro porty {ports:?} se nepodařilo \
                     nastavit; hráči zvenku se nemusí připojit"
                );
            }
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_name_contains_port() {
        assert_eq!(rule_name(4242), "Project Eden (4242)");
    }

    #[test]
    fn netsh_args_allow_inbound_tcp_port() {
        let args = netsh_add_args(4242);
        assert!(args.contains(&"name=Project Eden (4242)".to_owned()));
        assert!(args.contains(&"dir=in".to_owned()));
        assert!(args.contains(&"action=allow".to_owned()));
        assert!(args.contains(&"protocol=TCP".to_owned()));
        assert!(args.contains(&"localport=4242".to_owned()));
    }

    #[test]
    fn ps_quote_escapes_apostrophes() {
        assert_eq!(
            ps_single_quote(r"C:\Project Eden\server.exe"),
            r"'C:\Project Eden\server.exe'"
        );
        assert_eq!(ps_single_quote("a'b"), "'a''b'");
    }

    #[test]
    fn ports_include_https_only_when_enabled() {
        let mut config = Config::default();
        assert_eq!(ports_for(&config), vec![4242]);
        config.https_enabled = true;
        assert_eq!(ports_for(&config), vec![4242, 8443]);
        config.https_port = 4242;
        assert_eq!(ports_for(&config), vec![4242]);
    }

    #[test]
    fn cli_args_only_handle_setup_firewall() {
        assert_eq!(handle_cli_args(&[]), None);
        assert_eq!(handle_cli_args(&["config.toml".to_owned()]), None);
        // Na ne-Windows je to no-op s kódem 0; na Windows by
        // test sahal na reálný firewall, proto jen mimo Windows.
        #[cfg(not(target_os = "windows"))]
        assert_eq!(
            handle_cli_args(&["--setup-firewall".to_owned(), "4242".to_owned()]),
            Some(0)
        );
    }
}
