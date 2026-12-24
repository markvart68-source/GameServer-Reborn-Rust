//! Odměny hráčů: uvítací donuty a denní odměna za přihlášení.
//!
//! Obě funkce jsou ve výchozím nastavení vypnuté
//! (`welcome_donuts = 0`, `daily_reward_donuts = 0`) a zapínají
//! se v `config.toml`. Donuty se připisují přes
//! [`crate::currency_store`] (`donuts.txt` je zdroj pravdy,
//! `.currency` protobuf se synchronizuje), evidence
//! (uvítací bonus udělen / poslední den denní odměny) je
//! v tabulce `PlayerRewards` v `users.db` – aditivní tabulka,
//! starší databáze i originální server ji prostě ignorují.
//!
//! Připsání je best-effort: chyba nikdy nezablokuje vytvoření
//! účtu ani přihlášení, jen se zaloguje a nárok se uvolní, aby
//! šla odměna připsat při dalším pokusu. Nárok se nejdřív
//! atomicky zapíše do DB, takže opakované/souběžné přihlášení
//! odměnu nezdvojí.

use std::path::PathBuf;

use crate::app::AppState;
use crate::currency_store;
use crate::db::UserRecord;
use crate::routes::common::{iso8601_utc, now_secs};

/// Den v UTC jako `YYYY-MM-DD` pro daný unix čas (sekundy).
pub fn utc_day(secs: i64) -> String {
    iso8601_utc(secs)[..10].to_owned()
}

/// Cesta k měnovému souboru hráče: uložená `CurrencySavePath`,
/// jinak výchozí `data/<mayhemId>/<mayhemId>.currency` (a uloží
/// se do DB, stejně jako v currency routě). `None` pro
/// podezřelé MayhemId bez uložené cesty (ochrana proti `../`).
fn currency_path(state: &AppState, user: &UserRecord) -> Option<PathBuf> {
    let mayhem_id = user.mayhem_id.as_deref().filter(|id| !id.is_empty())?;
    if let Some(path) = user.currency_save_path.as_deref().filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let safe = mayhem_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !safe {
        tracing::warn!(mayhem_id, "odměna: podezřelé MayhemId, přeskakuji");
        return None;
    }
    let path = state
        .config
        .data_directory
        .join(mayhem_id)
        .join(format!("{mayhem_id}.currency"));
    if let Err(err) = state
        .db
        .update_currency_save_path(mayhem_id, &path.to_string_lossy())
    {
        tracing::warn!(%err, mayhem_id, "odměna: uložení CurrencySavePath selhalo");
    }
    Some(path)
}

/// Připíše donuty hráči přes currency_store. `false` při chybě.
fn add_donuts(state: &AppState, user: &UserRecord, amount: i64, kind: &str) -> bool {
    let Some(mayhem_id) = user.mayhem_id.as_deref().filter(|id| !id.is_empty()) else {
        return false;
    };
    let Some(path) = currency_path(state, user) else {
        return false;
    };
    match currency_store::add_donuts(mayhem_id, &path, state.config.starting_donuts, amount) {
        Ok(donuts) => {
            tracing::info!(
                mayhem_id,
                amount,
                balance = donuts.balance,
                kind,
                "odměna připsána"
            );
            true
        }
        Err(err) => {
            tracing::error!(%err, mayhem_id, kind, "připsání odměny selhalo");
            false
        }
    }
}

/// Uvítací donuty novému hráči – volat hned po úspěšném
/// vložení účtu do DB (connect i userdash signup). Jen jednou:
/// nárok hlídá `PlayerRewards.welcome_granted_at`, takže ani
/// opakované volání odměnu nezdvojí. Vypnuto při
/// `welcome_donuts <= 0`.
pub fn grant_welcome_donuts(state: &AppState, user: &UserRecord) {
    let amount = state.config.welcome_donuts;
    if amount <= 0 {
        return;
    }
    let Some(mayhem_id) = user.mayhem_id.as_deref().filter(|id| !id.is_empty()) else {
        return;
    };
    match state.db.claim_welcome_reward(mayhem_id, now_secs()) {
        Ok(true) => {
            if !add_donuts(state, user, amount, "welcome")
                && let Err(err) = state.db.release_welcome_reward(mayhem_id)
            {
                tracing::error!(%err, mayhem_id, "uvolnění nároku na uvítací donuty selhalo");
            }
        }
        Ok(false) => {}
        Err(err) => {
            tracing::error!(%err, mayhem_id, "nárok na uvítací donuty selhal");
        }
    }
}

/// Denní odměna za první přihlášení v daný den UTC – volat po
/// úspěšném přihlášení do hry (connect) i do user dashboardu.
/// Opakované přihlášení tentýž den nic nepřipíše (nárok hlídá
/// `PlayerRewards.last_daily_reward_day`). Vypnuto při
/// `daily_reward_donuts <= 0`.
pub fn grant_daily_reward(state: &AppState, user: &UserRecord) {
    grant_daily_reward_at(state, user, now_secs());
}

/// Jako [`grant_daily_reward`], ale s explicitním časem (testy).
pub fn grant_daily_reward_at(state: &AppState, user: &UserRecord, now_secs: i64) {
    let amount = state.config.daily_reward_donuts;
    if amount <= 0 {
        return;
    }
    let Some(mayhem_id) = user.mayhem_id.as_deref().filter(|id| !id.is_empty()) else {
        return;
    };
    let day = utc_day(now_secs);
    match state.db.claim_daily_reward(mayhem_id, &day) {
        Ok(Some(previous)) => {
            if !add_donuts(state, user, amount, "daily")
                && let Err(err) =
                    state
                        .db
                        .release_daily_reward(mayhem_id, &day, previous.as_deref())
            {
                tracing::error!(%err, mayhem_id, "uvolnění nároku na denní odměnu selhalo");
            }
        }
        Ok(None) => {}
        Err(err) => {
            tracing::error!(%err, mayhem_id, "nárok na denní odměnu selhal");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_day_boundaries() {
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(86_399), "1970-01-01");
        assert_eq!(utc_day(86_400), "1970-01-02");
        // 2026-12-24 03:09:49 UTC
        assert_eq!(utc_day(1_798_081_789), "2026-12-24");
        assert_eq!(utc_day(-1), "1969-12-31");
    }
}
