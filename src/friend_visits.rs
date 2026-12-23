//! Modul 20 · Návštěvy přátel.
//!
//! Náhrada za `src/lib/friendVisitTracking.js` originálu. Originál
//! tyto funkce nikde nevolal a tabulky `FriendVisits`/`FriendActions`
//! ani nevytvářel, takže šlo o mrtvý kód; tady jsou tabulky součástí
//! schématu a tracking je napojený na GET protoland přítele
//! a POST event (akce přítele v cizím městě).

use std::path::Path;

use prost::Message;

use crate::db::{Database, FriendAction, FriendVisit};
use crate::proto::data;
use crate::routes::common::now_secs;

#[derive(Debug, Clone, PartialEq)]
pub struct FriendActionsSummary {
    pub total_actions: i64,
    pub last_action_time: i64,
    pub unique_visitors: i64,
}

pub fn record_friend_visit(db: &Database, visitor_mayhem_id: &str, owner_mayhem_id: &str) {
    if let Err(err) = db.record_friend_visit(visitor_mayhem_id, owner_mayhem_id, now_secs()) {
        tracing::error!(%err, visitor_mayhem_id, owner_mayhem_id, "záznam návštěvy přítele selhal");
    }
}

#[allow(clippy::too_many_arguments)]
pub fn record_friend_action(
    db: &Database,
    visitor_mayhem_id: &str,
    visitor_name: &str,
    owner_mayhem_id: &str,
    building_instance: i64,
    action_type: &str,
    is_building: bool,
) {
    // Jako originál: nejdřív návštěva, pak akce (zvýší počítadlo).
    record_friend_visit(db, visitor_mayhem_id, owner_mayhem_id);
    if let Err(err) = db.record_friend_action(
        visitor_mayhem_id,
        visitor_name,
        owner_mayhem_id,
        building_instance,
        action_type,
        is_building,
        now_secs(),
    ) {
        tracing::error!(%err, visitor_mayhem_id, owner_mayhem_id, "záznam akce přítele selhal");
    }
}

pub fn get_friend_visitors(
    db: &Database,
    owner_mayhem_id: &str,
    max_results: i64,
) -> Vec<FriendVisit> {
    db.friend_visitors(owner_mayhem_id, max_results)
        .unwrap_or_else(|err| {
            tracing::error!(%err, owner_mayhem_id, "načtení návštěvníků selhalo");
            Vec::new()
        })
}

pub fn get_friend_actions(
    db: &Database,
    visitor_mayhem_id: &str,
    owner_mayhem_id: &str,
    max_results: i64,
) -> Vec<FriendAction> {
    db.friend_actions(Some(visitor_mayhem_id), owner_mayhem_id, max_results)
        .unwrap_or_else(|err| {
            tracing::error!(%err, visitor_mayhem_id, owner_mayhem_id, "načtení akcí přítele selhalo");
            Vec::new()
        })
}

pub fn get_all_land_friend_actions(
    db: &Database,
    owner_mayhem_id: &str,
    max_results: i64,
) -> Vec<FriendAction> {
    db.friend_actions(None, owner_mayhem_id, max_results)
        .unwrap_or_else(|err| {
            tracing::error!(%err, owner_mayhem_id, "načtení akcí v landu selhalo");
            Vec::new()
        })
}

/// Souhrn akcí jako originál: bere vyšší z počtu v DB a počtu
/// čekajících eventů v `.events` souboru (zpětná kompatibilita).
pub fn get_friend_actions_summary(
    db: &Database,
    data_directory: &Path,
    owner_mayhem_id: &str,
) -> FriendActionsSummary {
    let (mut total_actions, last_action_time, unique_visitors) =
        match db.friend_actions_summary(owner_mayhem_id) {
            Ok(summary) => summary,
            Err(err) => {
                tracing::error!(%err, owner_mayhem_id, "souhrn akcí přátel selhal");
                (0, None, 0)
            }
        };
    let mut last_action_time = last_action_time.unwrap_or_else(now_secs);

    let events_path = data_directory
        .join(owner_mayhem_id)
        .join(format!("{owner_mayhem_id}.events"));
    if let Ok(bytes) = std::fs::read(&events_path) {
        match data::EventsMessage::decode(bytes.as_slice()) {
            Ok(events) if !events.event.is_empty() => {
                let file_count = events.event.len() as i64;
                if file_count > total_actions {
                    total_actions = file_count;
                }
                // Originál četl neexistující `timestamp`; EventMessage
                // má createdAt/updatedAt, používáme ty.
                if let Some(last) = events.event.last() {
                    let event_time = last.updated_at.or(last.created_at).unwrap_or(0);
                    // createdAt může být v milisekundách; normalizujeme na sekundy.
                    let event_time = if event_time > 10_000_000_000 {
                        event_time / 1000
                    } else {
                        event_time
                    };
                    if event_time > last_action_time {
                        last_action_time = event_time;
                    }
                }
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, path = %events_path.display(), "events soubor nelze dekódovat");
            }
        }
    }

    FriendActionsSummary {
        total_actions,
        last_action_time,
        unique_visitors,
    }
}

pub fn clear_old_friend_visits(db: &Database, days_old: i64) -> usize {
    let cutoff = now_secs() - days_old * 24 * 60 * 60;
    db.clear_old_friend_visits(cutoff).unwrap_or_else(|err| {
        tracing::error!(%err, days_old, "čištění starých návštěv selhalo");
        0
    })
}

pub fn clear_old_friend_actions(db: &Database, days_old: i64) -> usize {
    let cutoff = now_secs() - days_old * 24 * 60 * 60;
    db.clear_old_friend_actions(cutoff).unwrap_or_else(|err| {
        tracing::error!(%err, days_old, "čištění starých akcí selhalo");
        0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visit_action_and_summary_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        let dir = std::env::temp_dir().join(format!("gsr-visits-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        record_friend_visit(&db, "222", "111");
        record_friend_action(&db, "222", "Marge", "111", 42, "tap", true);
        record_friend_action(&db, "333", "Bart", "111", 7, "steal", false);

        let visitors = get_friend_visitors(&db, "111", 50);
        assert_eq!(visitors.len(), 2);
        let marge = visitors
            .iter()
            .find(|v| v.visitor_mayhem_id == "222")
            .unwrap();
        assert_eq!(marge.actions, 1);

        let actions = get_friend_actions(&db, "222", "111", 100);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].building_instance, 42);
        assert_eq!(actions[0].action_type.as_deref(), Some("tap"));
        assert!(actions[0].is_building);

        assert_eq!(get_all_land_friend_actions(&db, "111", 200).len(), 2);

        let summary = get_friend_actions_summary(&db, &dir, "111");
        assert_eq!(summary.total_actions, 2);
        assert_eq!(summary.unique_visitors, 2);
        assert!(summary.last_action_time > 0);

        // Čištění: nic starého, pak vše s záporným oknem.
        assert_eq!(clear_old_friend_visits(&db, 30), 0);
        assert_eq!(clear_old_friend_actions(&db, -1), 2);
        assert_eq!(clear_old_friend_visits(&db, -1), 2);
        std::fs::remove_dir_all(dir).ok();
    }
}
