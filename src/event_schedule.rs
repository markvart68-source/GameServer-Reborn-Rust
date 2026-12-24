//! Plánování eventů od–do (dashboard Event).
//!
//! Admin naplánuje okno (začátek/konec) a herní čas eventu
//! (`lobbyTime`, stejně jako ruční nastavení). Plánovač
//! ([`spawn_scheduler`], kontrola každých 30 s, navíc
//! [`reconcile_throttled`] při dotazu hry na lobby/time)
//! v okně automaticky zapne naplánovaný event a po skončení
//! obnoví ručně nastavený čas. Plán má tedy přednost před
//! ručním nastavením, ale ruční nastavení se nemaže – po
//! skončení plánu se zase použije. Překrývající se plány:
//! vyhrává ten s nejpozdějším začátkem (při shodě novější).
//! Automatické zapnutí/vypnutí se zapisuje do audit logu
//! (actor `system`).

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};

use crate::app::AppState;
use crate::db::EventSchedule;
use crate::routes::common::now_secs;

/// Jak často plánovač kontroluje okna naplánovaných eventů.
pub const SCHEDULER_INTERVAL: Duration = Duration::from_secs(30);

/// Nejdelší povolené okno jednoho plánu (dny).
const MAX_WINDOW_SECS: i64 = 366 * 86_400;

/// Název eventu podle herního času z `assets/events.json`
/// (stejný seznam, ze kterého vybírá dashboard).
pub fn event_name_for(lobby_time_ms: i64) -> Option<String> {
    if lobby_time_ms == 0 {
        return None;
    }
    static EVENTS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let events = EVENTS.get_or_init(|| {
        serde_json::from_slice(include_bytes!("../assets/events.json"))
            .unwrap_or_else(|_| json!({}))
    });
    let seconds = if lobby_time_ms > 100_000_000_000 {
        lobby_time_ms / 1000
    } else {
        lobby_time_ms
    };
    events
        .as_object()?
        .values()
        .filter_map(Value::as_array)
        .flatten()
        .find(|e| e.get("timestamp").and_then(Value::as_i64) == Some(seconds))
        .and_then(|e| e.get("name").and_then(Value::as_str))
        .map(str::to_owned)
}

/// Herní čas eventu zadaný v sekundách převede na milisekundy
/// (stejná normalizace jako ruční nastavení v dashboardu).
pub fn normalize_lobby_time_ms(timestamp: i64) -> i64 {
    if timestamp > 0 && timestamp < 100_000_000_000 {
        timestamp * 1000
    } else {
        timestamp
    }
}

/// Čas okna zadaný v milisekundách převede na sekundy.
pub fn normalize_window_secs(timestamp: i64) -> i64 {
    if timestamp > 100_000_000_000 {
        timestamp / 1000
    } else {
        timestamp
    }
}

/// Stav plánu vůči času `now` pro zobrazení v dashboardu.
pub fn schedule_state(schedule: &EventSchedule, now: i64) -> &'static str {
    if !schedule.enabled {
        "disabled"
    } else if now < schedule.starts_at {
        "upcoming"
    } else if now < schedule.ends_at {
        "active"
    } else {
        "ended"
    }
}

/// Ověří vstupy nového plánu; vrací očištěný název, nebo
/// českou chybovou hlášku pro dashboard.
pub fn validate_schedule(
    name: &str,
    lobby_time_ms: i64,
    starts_at: i64,
    ends_at: i64,
    now: i64,
) -> Result<String, String> {
    let name = name.trim();
    if name.chars().count() > 100 || name.chars().any(|c| c.is_control()) {
        return Err("Název plánu smí mít nejvýš 100 znaků.".to_owned());
    }
    if lobby_time_ms <= 0 {
        return Err("Vyber event, který se má naplánovat.".to_owned());
    }
    if ends_at <= starts_at {
        return Err("Konec plánu musí být po jeho začátku.".to_owned());
    }
    if ends_at <= now {
        return Err("Konec plánu už proběhl – naplánuj budoucí okno.".to_owned());
    }
    if ends_at - starts_at > MAX_WINDOW_SECS {
        return Err("Plán smí trvat nejvýš 366 dní.".to_owned());
    }
    Ok(name.to_owned())
}

/// Plán, který má v čase `now` platit: zapnutý a uvnitř okna;
/// při překryvu vyhrává nejpozdější začátek, pak nejvyšší id.
pub fn desired_schedule(schedules: &[EventSchedule], now: i64) -> Option<&EventSchedule> {
    schedules
        .iter()
        .filter(|s| s.enabled && s.starts_at <= now && now < s.ends_at)
        .max_by_key(|s| (s.starts_at, s.id))
}

/// Srovná efektivní herní čas (`state.lobby_time`) s plány
/// a ručním nastavením. Přechody (zapnutí/vypnutí/přepnutí
/// plánu) zapíše do audit logu jako actor `system`.
/// Volat mimo async kontext nebo přes `spawn_blocking`
/// (čte databázi); chybu databáze jen zaloguje a čas nemění.
pub fn reconcile(state: &AppState, now: i64) {
    state.last_schedule_check.store(now, Ordering::Relaxed);
    let schedules = match state.db.list_event_schedules() {
        Ok(schedules) => schedules,
        Err(err) => {
            tracing::error!(%err, "čtení naplánovaných eventů selhalo");
            return;
        }
    };
    let desired = desired_schedule(&schedules, now);
    let desired_id = desired.map_or(0, |s| s.id);
    let desired_lobby = desired.map_or_else(
        || state.manual_lobby_time.load(Ordering::Relaxed),
        |s| s.lobby_time_ms,
    );
    let previous_id = state.active_schedule_id.load(Ordering::Relaxed);
    if desired_id != previous_id {
        state
            .active_schedule_id
            .store(desired_id, Ordering::Relaxed);
        state.lobby_time.store(desired_lobby, Ordering::Relaxed);
        if previous_id != 0 {
            let previous_name = schedules
                .iter()
                .find(|s| s.id == previous_id)
                .map_or_else(String::new, |s| s.name.clone());
            audit_system(
                state,
                "event_schedule_ended",
                &format!("id={previous_id} name={previous_name:?}"),
                now,
            );
            tracing::info!(schedule_id = previous_id, "naplánovaný event skončil");
        }
        if let Some(schedule) = desired {
            audit_system(
                state,
                "event_schedule_started",
                &format!(
                    "id={} name={:?} lobbyTime={} ends_at={}",
                    schedule.id, schedule.name, schedule.lobby_time_ms, schedule.ends_at
                ),
                now,
            );
            tracing::info!(
                schedule_id = schedule.id,
                lobby_time = schedule.lobby_time_ms,
                "naplánovaný event zapnut"
            );
        }
    } else if state.lobby_time.load(Ordering::Relaxed) != desired_lobby {
        // Ruční nastavení bez aktivního plánu (nebo po jeho
        // smazání) – audit už zapsal dashboard, tady jen srovnat.
        state.lobby_time.store(desired_lobby, Ordering::Relaxed);
    }
}

fn audit_system(state: &AppState, action: &str, detail: &str, now: i64) {
    if let Err(err) = state
        .db
        .insert_audit_log("system", "system", action, detail, now)
    {
        tracing::error!(%err, action, "zápis do audit logu selhal");
    }
}

/// [`reconcile`] nejvýš jednou za 10 sekund – pojistka pro
/// dotazy hry na lobby/time, kdyby plánovač neběžel (a aby
/// se event zapnul/vypnul i bez zásahu admina).
pub fn reconcile_throttled(state: &AppState) {
    let now = now_secs();
    if now - state.last_schedule_check.load(Ordering::Relaxed) >= 10 {
        reconcile(state, now);
    }
}

/// Plánovač na pozadí: hned po startu srovná čas s plány
/// (event v okně se zapne i po restartu serveru) a pak
/// kontroluje každých [`SCHEDULER_INTERVAL`].
pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(async move {
        loop {
            let state = state.clone();
            if let Err(err) =
                tokio::task::spawn_blocking(move || reconcile(&state, now_secs())).await
            {
                tracing::error!(%err, "plánovač eventů selhal");
            }
            tokio::time::sleep(SCHEDULER_INTERVAL).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(id: i64, starts_at: i64, ends_at: i64, enabled: bool) -> EventSchedule {
        EventSchedule {
            id,
            name: format!("plán {id}"),
            lobby_time_ms: 1_700_000_000_000 + id,
            starts_at,
            ends_at,
            enabled,
            created_by: "admin@example.com".to_owned(),
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn desired_schedule_window_and_overlap() {
        let schedules = vec![
            schedule(1, 100, 200, true),
            schedule(2, 150, 300, true),
            schedule(3, 150, 400, false),
        ];
        assert_eq!(desired_schedule(&schedules, 99), None);
        assert_eq!(desired_schedule(&schedules, 100).unwrap().id, 1);
        // Překryv: vyhrává pozdější začátek; vypnutý se nepočítá.
        assert_eq!(desired_schedule(&schedules, 150).unwrap().id, 2);
        assert_eq!(desired_schedule(&schedules, 200).unwrap().id, 2);
        // Konec je výlučný.
        assert_eq!(desired_schedule(&schedules, 300), None);
        assert_eq!(schedule_state(&schedules[0], 50), "upcoming");
        assert_eq!(schedule_state(&schedules[0], 150), "active");
        assert_eq!(schedule_state(&schedules[0], 250), "ended");
        assert_eq!(schedule_state(&schedules[2], 200), "disabled");
    }

    #[test]
    fn validate_schedule_rules() {
        assert!(validate_schedule(" Halloween ", 1000, 100, 200, 50).is_ok());
        assert_eq!(
            validate_schedule("Halloween", 1000, 100, 200, 50).unwrap(),
            "Halloween"
        );
        assert!(validate_schedule("", 0, 100, 200, 50).is_err());
        assert!(validate_schedule("", 1000, 200, 200, 50).is_err());
        assert!(validate_schedule("", 1000, 100, 200, 200).is_err());
        assert!(validate_schedule("", 1000, 100, 100 + MAX_WINDOW_SECS + 1, 50).is_err());
        assert!(validate_schedule(&"x".repeat(101), 1000, 100, 200, 50).is_err());
        assert_eq!(normalize_lobby_time_ms(1_700_000_000), 1_700_000_000_000);
        assert_eq!(
            normalize_lobby_time_ms(1_700_000_000_000),
            1_700_000_000_000
        );
        assert_eq!(normalize_window_secs(1_700_000_000_000), 1_700_000_000);
        assert_eq!(normalize_window_secs(1_700_000_000), 1_700_000_000);
    }
}
