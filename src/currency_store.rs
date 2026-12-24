//! Ukládání donutů (měny) hráče.
//!
//! Zdroj pravdy je čitelný `donuts.txt` ve složce hráče
//! (`data/<mayhemId>/donuts.txt`), aby šel zůstatek jednoduše
//! ručně upravit v textovém editoru i za běhu serveru – načítá se
//! při každém požadavku hry/dashboardu. Vedle něj se dál udržuje
//! synchronizovaný protobuf soubor `<mayhemId>.currency` jako
//! v originálu (kompatibilita, záloha, import dat z originálu);
//! herní protokol se nemění, hra dál dostává protobuf `CurrencyData`.
//!
//! Migrace: když `donuts.txt` neexistuje, načte se starý
//! `.currency` protobuf a `donuts.txt` se z něj vytvoří.
//! Neplatný `donuts.txt` (např. nečíselný `balance`) server
//! neshodí: zaloguje se warning, použije se hodnota z `.currency`
//! a soubor se nepřepíše, aby ruční editace nezmizela – po opravě
//! čísla se zase začne používat.

use std::path::{Path, PathBuf};

use prost::Message;

use crate::proto::data;
use crate::routes::common::now_ms;

/// Konstanta `createdAt` z originálu.
pub const CURRENCY_CREATED_AT: i64 = 1_715_911_362;

/// Zůstatek donutů hráče (odpovídá protobuf `CurrencyData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Donuts {
    pub balance: i32,
    pub total_purchased: i32,
    pub total_awarded: i32,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Donuts {
    fn starting(amount: i64) -> Self {
        let amount = clamp_i32(amount);
        Self {
            balance: amount,
            total_purchased: 0,
            total_awarded: amount,
            created_at: CURRENCY_CREATED_AT,
            updated_at: now_ms(),
        }
    }

    fn from_protobuf(message: &data::CurrencyData) -> Self {
        let balance = message.vc_balance.unwrap_or(0);
        Self {
            balance,
            total_purchased: message.vc_total_purchased.unwrap_or(0),
            total_awarded: message.vc_total_awarded.unwrap_or(balance),
            created_at: message.created_at.unwrap_or(CURRENCY_CREATED_AT),
            updated_at: message.updated_at.unwrap_or_else(now_ms),
        }
    }

    /// Protobuf zpráva pro herní protokol / `.currency` soubor.
    pub fn to_protobuf(&self, land_id: &str) -> data::CurrencyData {
        data::CurrencyData {
            id: Some(land_id.to_owned()),
            vc_total_purchased: Some(self.total_purchased),
            vc_total_awarded: Some(self.total_awarded),
            vc_balance: Some(self.balance),
            created_at: Some(self.created_at),
            updated_at: Some(self.updated_at),
            unverified: None,
        }
    }

    fn render_txt(&self) -> String {
        format!(
            "# Donuty hráče – uprav číslo a ulož, server si ho načte\n\
             # při dalším požadavku hry. Neměň názvy klíčů.\n\
             balance={}\n\
             total_purchased={}\n\
             total_awarded={}\n\
             created_at={}\n\
             updated_at={}\n",
            self.balance,
            self.total_purchased,
            self.total_awarded,
            self.created_at,
            self.updated_at
        )
    }

    /// Parsuje `donuts.txt` (klíč=hodnota, `#` komentáře).
    /// Povinný je jen `balance`, ostatní klíče mají rozumné výchozí
    /// hodnoty; neznámé klíče se ignorují.
    fn from_txt(text: &str) -> Result<Self, String> {
        let mut balance = None;
        let mut total_purchased = None;
        let mut total_awarded = None;
        let mut created_at = None;
        let mut updated_at = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!("řádek bez '=': {line}"));
            };
            let (key, value) = (key.trim(), value.trim());
            let parsed: i64 = value
                .parse()
                .map_err(|_| format!("hodnota {key} není číslo: {value}"))?;
            match key {
                "balance" => balance = Some(clamp_i32(parsed)),
                "total_purchased" => total_purchased = Some(clamp_i32(parsed)),
                "total_awarded" => total_awarded = Some(clamp_i32(parsed)),
                "created_at" => created_at = Some(parsed),
                "updated_at" => updated_at = Some(parsed),
                _ => {}
            }
        }
        let balance = balance.ok_or_else(|| "chybí balance".to_owned())?;
        Ok(Self {
            balance,
            total_purchased: total_purchased.unwrap_or(0),
            total_awarded: total_awarded.unwrap_or(balance),
            created_at: created_at.unwrap_or(CURRENCY_CREATED_AT),
            updated_at: updated_at.unwrap_or_else(now_ms),
        })
    }
}

fn clamp_i32(value: i64) -> i32 {
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Cesta k `donuts.txt` vedle `.currency` souboru hráče.
pub fn donuts_txt_path(currency_path: &Path) -> PathBuf {
    match currency_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => parent.join("donuts.txt"),
        None => PathBuf::from("donuts.txt"),
    }
}

fn read_protobuf(currency_path: &Path) -> Option<Donuts> {
    let bytes = std::fs::read(currency_path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    data::CurrencyData::decode(bytes.as_slice())
        .ok()
        .map(|message| Donuts::from_protobuf(&message))
}

enum TxtState {
    Missing,
    Valid(Donuts),
    Invalid,
}

fn read_txt(currency_path: &Path) -> TxtState {
    let path = donuts_txt_path(currency_path);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return TxtState::Missing,
        Err(err) => {
            tracing::warn!(%err, path = %path.display(), "donuts.txt nelze přečíst, používám .currency");
            return TxtState::Invalid;
        }
    };
    match Donuts::from_txt(&text) {
        Ok(donuts) => TxtState::Valid(donuts),
        Err(err) => {
            tracing::warn!(path = %path.display(), "neplatný donuts.txt ({err}), používám .currency a soubor nepřepisuji");
            TxtState::Invalid
        }
    }
}

fn write_protobuf(land_id: &str, currency_path: &Path, donuts: &Donuts) -> std::io::Result<()> {
    if let Some(parent) = currency_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(currency_path, donuts.to_protobuf(land_id).encode_to_vec())
}

fn write_txt(currency_path: &Path, donuts: &Donuts) -> std::io::Result<()> {
    let path = donuts_txt_path(currency_path);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, donuts.render_txt())
}

/// Načte donuty hráče; `donuts.txt` je zdroj pravdy, jinak migrace
/// z `.currency`, jinak inicializace na `starting_donuts`.
/// Vedlejší soubory se při načtení dosynchronizují.
pub fn load(land_id: &str, currency_path: &Path, starting_donuts: i64) -> std::io::Result<Donuts> {
    match read_txt(currency_path) {
        TxtState::Valid(donuts) => {
            // Ruční editace txt se promítne i do .currency zálohy.
            if let Err(err) = write_protobuf(land_id, currency_path, &donuts) {
                tracing::warn!(%err, land_id, "synchronizace .currency z donuts.txt selhala");
            }
            Ok(donuts)
        }
        TxtState::Invalid => match read_protobuf(currency_path) {
            Some(donuts) => Ok(donuts),
            None => {
                let donuts = Donuts::starting(starting_donuts);
                write_protobuf(land_id, currency_path, &donuts)?;
                Ok(donuts)
            }
        },
        TxtState::Missing => {
            let donuts =
                read_protobuf(currency_path).unwrap_or_else(|| Donuts::starting(starting_donuts));
            write_txt(currency_path, &donuts)?;
            write_protobuf(land_id, currency_path, &donuts)?;
            Ok(donuts)
        }
    }
}

/// Uloží donuty do `donuts.txt` i `.currency`. Neplatný existující
/// `donuts.txt` se nepřepíše (uloží se jen `.currency`).
pub fn save(land_id: &str, currency_path: &Path, donuts: &Donuts) -> std::io::Result<()> {
    if !matches!(read_txt(currency_path), TxtState::Invalid) {
        write_txt(currency_path, donuts)?;
    }
    write_protobuf(land_id, currency_path, donuts)
}

/// Přičte donuty hráči (odměny, admin akce): načte přes
/// [`load`] (donuts.txt je zdroj pravdy, případná inicializace
/// na `starting_donuts`), zvýší `balance` i `total_awarded`
/// (saturace na i32 rozsah) a uloží přes [`save`].
pub fn add_donuts(
    land_id: &str,
    currency_path: &Path,
    starting_donuts: i64,
    amount: i64,
) -> std::io::Result<Donuts> {
    let mut donuts = load(land_id, currency_path, starting_donuts)?;
    donuts.balance = clamp_i32(i64::from(donuts.balance).saturating_add(amount));
    donuts.total_awarded = clamp_i32(i64::from(donuts.total_awarded).saturating_add(amount));
    donuts.updated_at = now_ms();
    save(land_id, currency_path, &donuts)?;
    Ok(donuts)
}

/// Jen přečte zůstatek bez vedlejších zápisů (výpis v dashboardu).
pub fn peek_balance(currency_path: &Path, starting_donuts: i64) -> i64 {
    match read_txt(currency_path) {
        TxtState::Valid(donuts) => i64::from(donuts.balance),
        _ => read_protobuf(currency_path)
            .map(|donuts| i64::from(donuts.balance))
            .unwrap_or(starting_donuts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_currency_path(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gsr-currency-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("111.currency")
    }

    #[test]
    fn init_creates_txt_and_protobuf() {
        let path = temp_currency_path("init");
        let donuts = load("111", &path, 25).unwrap();
        assert_eq!(donuts.balance, 25);
        let txt = std::fs::read_to_string(donuts_txt_path(&path)).unwrap();
        assert!(txt.contains("balance=25"));
        assert_eq!(read_protobuf(&path).unwrap().balance, 25);
    }

    #[test]
    fn migrates_from_currency_protobuf() {
        let path = temp_currency_path("migrate");
        let old = Donuts {
            balance: 777,
            total_purchased: 100,
            total_awarded: 677,
            created_at: 123,
            updated_at: 456,
        };
        write_protobuf("111", &path, &old).unwrap();
        let donuts = load("111", &path, 25).unwrap();
        assert_eq!(donuts, old);
        let txt = std::fs::read_to_string(donuts_txt_path(&path)).unwrap();
        assert!(txt.contains("balance=777"));
        assert!(txt.contains("total_purchased=100"));
    }

    #[test]
    fn manual_txt_edit_wins_and_syncs_protobuf() {
        let path = temp_currency_path("edit");
        load("111", &path, 25).unwrap();
        std::fs::write(donuts_txt_path(&path), "# ruční úprava\nbalance = 9999\n").unwrap();
        let donuts = load("111", &path, 25).unwrap();
        assert_eq!(donuts.balance, 9999);
        assert_eq!(donuts.total_awarded, 9999);
        assert_eq!(read_protobuf(&path).unwrap().balance, 9999);
        assert_eq!(peek_balance(&path, 25), 9999);
    }

    #[test]
    fn save_after_delta_writes_both() {
        let path = temp_currency_path("delta");
        let mut donuts = load("111", &path, 25).unwrap();
        donuts.balance += 10;
        donuts.total_awarded += 10;
        donuts.updated_at = now_ms();
        save("111", &path, &donuts).unwrap();
        let txt = std::fs::read_to_string(donuts_txt_path(&path)).unwrap();
        assert!(txt.contains("balance=35"));
        assert_eq!(load("111", &path, 25).unwrap().balance, 35);
        assert_eq!(read_protobuf(&path).unwrap().balance, 35);
    }

    #[test]
    fn add_donuts_initializes_and_accumulates() {
        let path = temp_currency_path("add");
        // Nový hráč: starting 25 + uvítacích 100.
        let donuts = add_donuts("111", &path, 25, 100).unwrap();
        assert_eq!(donuts.balance, 125);
        assert_eq!(donuts.total_awarded, 125);
        // Další připsání už starting znovu nepřidá.
        let donuts = add_donuts("111", &path, 25, 10).unwrap();
        assert_eq!(donuts.balance, 135);
        let txt = std::fs::read_to_string(donuts_txt_path(&path)).unwrap();
        assert!(txt.contains("balance=135"));
        assert_eq!(read_protobuf(&path).unwrap().balance, 135);
        // Saturace místo přetečení.
        let donuts = add_donuts("111", &path, 25, i64::MAX).unwrap();
        assert_eq!(donuts.balance, i32::MAX);
    }

    #[test]
    fn invalid_txt_falls_back_and_is_not_overwritten() {
        let path = temp_currency_path("invalid");
        load("111", &path, 25).unwrap();
        std::fs::write(donuts_txt_path(&path), "balance=hodně\n").unwrap();
        let donuts = load("111", &path, 25).unwrap();
        assert_eq!(donuts.balance, 25);
        // Ani save nesmí neplatný soubor přepsat.
        let mut changed = donuts;
        changed.balance = 40;
        save("111", &path, &changed).unwrap();
        let txt = std::fs::read_to_string(donuts_txt_path(&path)).unwrap();
        assert!(txt.contains("balance=hodně"));
        assert_eq!(read_protobuf(&path).unwrap().balance, 40);
        assert_eq!(peek_balance(&path, 25), 40);
    }
}
