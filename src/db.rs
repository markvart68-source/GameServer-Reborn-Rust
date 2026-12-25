//! Databáze uživatelů (SQLite).
//!
//! Náhrada za `src/lib/db.js` + inicializaci v `setup.js` originálu.
//! Schéma tabulek `UserData` a `Friends` i indexy jsou záměrně totožné,
//! aby šla použít existující `users.db`. Místo sqlx je zvolen rusqlite:
//! jedna vestavěná databáze, synchronní API obalené `Mutex`em a volané
//! přes `spawn_blocking` je pro tento server jednodušší a bez nutnosti
//! mít při kompilaci dostupnou databázi pro kontrolu dotazů.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

use crate::admin_auth::AdminRole;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("chyba databáze: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("nelze vytvořit datový adresář {path}: {source}")]
    CreateDir {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Jeden řádek tabulky `UserData` (sloupce jako v originálu).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserRecord {
    pub mayhem_id: Option<String>,
    pub user_id: Option<i64>,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    pub user_cred: Option<i64>,
    pub user_access_token: Option<String>,
    pub user_access_code: Option<String>,
    pub user_refresh_token: Option<String>,
    pub session_id: Option<String>,
    pub session_key: Option<String>,
    pub whole_land_token: Option<String>,
    pub land_save_path: Option<String>,
    pub currency_save_path: Option<String>,
    pub advertising_id: Option<String>,
    pub last_played_time: Option<i64>,
}

pub struct Database {
    conn: Mutex<Connection>,
    /// Cesta k souboru databáze (None = v paměti); pro reopen
    /// po obnově zálohy, kdy se soubor na disku vymění.
    path: Option<PathBuf>,
}

impl Database {
    /// Otevře (a případně vytvoří) databázi, nastaví pragmy jako originál
    /// a zajistí schéma. Volat mimo async kontext nebo přes `spawn_blocking`.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|source| DbError::CreateDir {
                path: parent.to_owned(),
                source,
            })?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn, Some(path.to_owned()))
    }

    /// Databáze v paměti – pro testy.
    pub fn open_in_memory() -> Result<Self, DbError> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, path: Option<PathBuf>) -> Result<Self, DbError> {
        Self::setup(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path,
        })
    }

    fn setup(conn: &Connection) -> Result<(), DbError> {
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
        // Stejné pragmy jako db.js originálu.
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -64000;
             PRAGMA temp_store = MEMORY;
             PRAGMA mmap_size = 30000000;
             PRAGMA foreign_keys = ON;",
        )?;
        conn.execute_batch(SCHEMA)?;
        // Migrace pro starší databáze bez LastPlayedTime (jako setup.js).
        let has_column: bool = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('UserData') WHERE name = 'LastPlayedTime'",
            [],
            |row| row.get::<_, i64>(0),
        )? > 0;
        if !has_column {
            conn.execute_batch("ALTER TABLE UserData ADD COLUMN LastPlayedTime INTEGER;")?;
        }
        // Datum vzniku účtu pro statistiky nových účtů. Starší
        // databáze ho nemají – zůstane NULL (neznámé) a statistiky
        // takové účty do nových nepočítají.
        let has_created_at: bool = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('UserData') WHERE name = 'CreatedAt'",
            [],
            |row| row.get::<_, i64>(0),
        )? > 0;
        if !has_created_at {
            conn.execute_batch("ALTER TABLE UserData ADD COLUMN CreatedAt INTEGER;")?;
        }
        // Více admin účtů s rolemi: starší databáze mají
        // AdminAccount bez role/pozvánky a audit bez role
        // aktéra. Migrace je aditivní – stávající účet dostane
        // výchozí roli `admin` (je to první admin) a funguje dál
        // beze změny hesla i 2FA.
        for (table, column, ddl) in [
            (
                "AdminAccount",
                "role",
                "ALTER TABLE AdminAccount ADD COLUMN role TEXT NOT NULL DEFAULT 'admin'",
            ),
            (
                "AdminAccount",
                "invite_token_hash",
                "ALTER TABLE AdminAccount ADD COLUMN invite_token_hash TEXT",
            ),
            (
                "AdminAccount",
                "invite_expires_at",
                "ALTER TABLE AdminAccount ADD COLUMN invite_expires_at INTEGER",
            ),
            (
                "AdminAccount",
                "invited_by",
                "ALTER TABLE AdminAccount ADD COLUMN invited_by TEXT",
            ),
            (
                "AdminAuditLog",
                "role",
                "ALTER TABLE AdminAuditLog ADD COLUMN role TEXT NOT NULL DEFAULT ''",
            ),
        ] {
            let exists: bool = conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = '{column}'"
                ),
                [],
                |row| row.get::<_, i64>(0),
            )? > 0;
            if !exists {
                conn.execute_batch(ddl)?;
            }
        }
        Ok(())
    }

    /// WAL checkpoint – před zálohou, aby samotný `users.db`
    /// obsahoval všechna data (WAL/SHM se nezálohují).
    pub fn checkpoint(&self) -> Result<(), DbError> {
        self.lock()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// Znovu otevře databázi ze souboru – po obnově zálohy,
    /// kdy se `users.db` na disku vyměnil pod otevřeným spojením.
    /// U databáze v paměti nedělá nic.
    pub fn reopen(&self) -> Result<(), DbError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let conn = Connection::open(path)?;
        Self::setup(&conn)?;
        *self.lock() = conn;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("databázový mutex je otrávený")
    }

    /// Ověří, že databáze odpovídá (pro health endpoint).
    pub fn ping(&self) -> Result<(), DbError> {
        self.lock().query_row("SELECT 1", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn journal_mode(&self) -> Result<String, DbError> {
        Ok(self
            .lock()
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?)
    }

    pub fn user_count(&self) -> Result<i64, DbError> {
        Ok(self
            .lock()
            .query_row("SELECT COUNT(*) FROM UserData", [], |row| row.get(0))?)
    }

    /// `PRAGMA integrity_check` – řádky výsledku, `["ok"]` =
    /// databáze v pořádku. Běží na samostatném read-only
    /// spojení, aby dlouhá kontrola velké databáze nedržela
    /// zámek hlavního spojení a neblokovala provoz; jen
    /// databáze v paměti (testy) použije hlavní spojení.
    pub fn integrity_check(&self) -> Result<Vec<String>, DbError> {
        fn run(conn: &Connection) -> Result<Vec<String>, DbError> {
            let mut stmt = conn.prepare("PRAGMA integrity_check")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut messages = Vec::new();
            for row in rows {
                messages.push(row?);
            }
            Ok(messages)
        }
        match &self.path {
            Some(path) => {
                let conn =
                    Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
                run(&conn)
            }
            None => run(&self.lock()),
        }
    }

    pub fn insert_user(&self, user: &UserRecord) -> Result<(), DbError> {
        // CreatedAt (unix sekundy) se plní při vzniku účtu pro
        // statistiky nových účtů; není součástí UserRecord.
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.lock().execute(
            "INSERT INTO UserData (
                MayhemId, UserId, UserName, UserEmail, UserCred,
                UserAccessToken, UserAccessCode, UserRefreshToken,
                SessionId, SessionKey, WholeLandToken,
                LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime,
                CreatedAt
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                user.mayhem_id,
                user.user_id,
                user.user_name,
                user.user_email,
                user.user_cred,
                user.user_access_token,
                user.user_access_code,
                user.user_refresh_token,
                user.session_id,
                user.session_key,
                user.whole_land_token,
                user.land_save_path,
                user.currency_save_path,
                user.advertising_id,
                user.last_played_time,
                created_at,
            ],
        )?;
        Ok(())
    }

    /// Nastaví datum vzniku účtu (unix sekundy, `None` = neznámé).
    /// Pro testy a případné ruční doplnění u starších účtů.
    pub fn update_user_created_at(
        &self,
        mayhem_id: &str,
        created_at: Option<i64>,
    ) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET CreatedAt = ?1 WHERE MayhemId = ?2",
            params![created_at, mayhem_id],
        )?)
    }

    pub fn user_by_mayhem_id(&self, mayhem_id: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE MayhemId = ?1",
            params![mayhem_id],
        )
    }

    /// Uživatel podle MayhemId **nebo** UserId (jako dotazy originálu
    /// `WHERE MayhemId = ? OR UserId = ?`).
    pub fn user_by_mayhem_or_user_id(&self, id: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE MayhemId = ?1 OR UserId = ?1 LIMIT 1",
            params![id],
        )
    }

    /// Uživatel podle přesného uživatelského jména (avatary
    /// v žebříčku, kde se MayhemId záměrně neposílá).
    pub fn user_by_username(&self, username: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserName = ?1 LIMIT 1",
            params![username],
        )
    }

    pub fn user_by_user_id(&self, user_id: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserId = ?1",
            params![user_id],
        )
    }

    pub fn user_by_access_token(&self, token: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserAccessToken = ?1 LIMIT 1",
            params![token],
        )
    }

    fn query_user(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Option<UserRecord>, DbError> {
        let conn = self.lock();
        let user = conn
            .query_row(sql, params, |row| {
                Ok(UserRecord {
                    mayhem_id: row.get(0)?,
                    user_id: row.get(1)?,
                    user_name: row.get(2)?,
                    user_email: row.get(3)?,
                    user_cred: row.get(4)?,
                    user_access_token: row.get(5)?,
                    user_access_code: row.get(6)?,
                    user_refresh_token: row.get(7)?,
                    session_id: row.get(8)?,
                    session_key: row.get(9)?,
                    whole_land_token: row.get(10)?,
                    land_save_path: row.get(11)?,
                    currency_save_path: row.get(12)?,
                    advertising_id: row.get(13)?,
                    last_played_time: row.get(14)?,
                })
            })
            .optional()?;
        Ok(user)
    }

    pub fn update_whole_land_token(&self, mayhem_id: &str, token: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET WholeLandToken = ?1 WHERE MayhemId = ?2",
            params![token, mayhem_id],
        )?;
        Ok(())
    }

    pub fn update_land_save_path(&self, mayhem_id: &str, path: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET LandSavePath = ?1 WHERE MayhemId = ?2",
            params![path, mayhem_id],
        )?;
        Ok(())
    }

    pub fn update_currency_save_path(&self, mayhem_id: &str, path: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET CurrencySavePath = ?1 WHERE MayhemId = ?2",
            params![path, mayhem_id],
        )?;
        Ok(())
    }

    pub fn update_last_played(&self, mayhem_id: &str, when_ms: i64) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET LastPlayedTime = ?1 WHERE MayhemId = ?2",
            params![when_ms, mayhem_id],
        )?;
        Ok(())
    }

    // --- Dashboardy (Fáze 4) ---

    /// Stránkovaný výpis uživatelů pro admin dashboard; `query`
    /// filtruje LIKE přes jméno/e-mail/MayhemId/UserId jako originál.
    pub fn list_users(
        &self,
        page: i64,
        page_size: i64,
        query: &str,
    ) -> Result<Vec<UserRecord>, DbError> {
        let offset = (page.max(1) - 1) * page_size.max(1);
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData
             WHERE ?1 = '' OR UserName LIKE ?2 OR UserEmail LIKE ?2
                OR MayhemId LIKE ?2 OR CAST(UserId AS TEXT) LIKE ?2
             ORDER BY UserId LIMIT ?3 OFFSET ?4",
        )?;
        let like = format!("%{query}%");
        let rows = stmt.query_map(params![query, like, page_size.max(1), offset], |row| {
            Ok(UserRecord {
                mayhem_id: row.get(0)?,
                user_id: row.get(1)?,
                user_name: row.get(2)?,
                user_email: row.get(3)?,
                user_cred: row.get(4)?,
                user_access_token: row.get(5)?,
                user_access_code: row.get(6)?,
                user_refresh_token: row.get(7)?,
                session_id: row.get(8)?,
                session_key: row.get(9)?,
                whole_land_token: row.get(10)?,
                land_save_path: row.get(11)?,
                currency_save_path: row.get(12)?,
                advertising_id: row.get(13)?,
                last_played_time: row.get(14)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Update jednoho pole uživatele z admin dashboardu. `field` musí
    /// být z allowlistu volajícího; tady se mapuje na pevný SQL.
    pub fn update_user_field(
        &self,
        mayhem_id: &str,
        field: &str,
        new_value: &str,
    ) -> Result<usize, DbError> {
        let sql = match field {
            "UserName" => "UPDATE UserData SET UserName = ?1 WHERE MayhemId = ?2",
            "UserEmail" => "UPDATE UserData SET UserEmail = ?1 WHERE MayhemId = ?2",
            "MayhemId" => "UPDATE UserData SET MayhemId = ?1 WHERE MayhemId = ?2",
            "UserId" => "UPDATE UserData SET UserId = ?1 WHERE MayhemId = ?2",
            _ => return Ok(0),
        };
        Ok(self.lock().execute(sql, params![new_value, mayhem_id])?)
    }

    pub fn delete_user_by_mayhem_id(&self, mayhem_id: &str) -> Result<usize, DbError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM Friends WHERE ownerMayhemId = ?1 OR friendMayhemId = ?1",
            params![mayhem_id],
        )?;
        // Ban/whitelist smazaného hráče nemá smysl držet; historie
        // přihlášení (PlayerLogins) zůstává jako admin přehled.
        conn.execute(
            "DELETE FROM PlayerAccess WHERE mayhem_id = ?1",
            params![mayhem_id],
        )?;
        conn.execute(
            "DELETE FROM PlayerRewards WHERE mayhem_id = ?1",
            params![mayhem_id],
        )?;
        Ok(conn.execute(
            "DELETE FROM UserData WHERE MayhemId = ?1",
            params![mayhem_id],
        )?)
    }

    pub fn update_username_by_token(&self, token: &str, username: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET UserName = ?1 WHERE UserAccessToken = ?2",
            params![username, token],
        )?)
    }

    pub fn update_email_by_token(&self, token: &str, email: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET UserEmail = ?1 WHERE UserAccessToken = ?2",
            params![email, token],
        )?)
    }

    /// Přátelé/pending seznamy pro user dashboard (join s UserData).
    pub fn dashboard_friends(
        &self,
        owner_mayhem_id: &str,
        status: &str,
        inbound: bool,
    ) -> Result<Vec<UserRecord>, DbError> {
        let conn = self.lock();
        let sql = if inbound {
            "SELECT u.MayhemId, u.UserId, u.UserName, u.UserEmail, u.UserCred,
                    u.UserAccessToken, u.UserAccessCode, u.UserRefreshToken,
                    u.SessionId, u.SessionKey, u.WholeLandToken,
                    u.LandSavePath, u.CurrencySavePath, u.AdvertisingId, u.LastPlayedTime
             FROM UserData u WHERE u.MayhemId IN (
                SELECT ownerMayhemId FROM Friends
                WHERE friendMayhemId = ?1 AND status = ?2)"
        } else {
            "SELECT u.MayhemId, u.UserId, u.UserName, u.UserEmail, u.UserCred,
                    u.UserAccessToken, u.UserAccessCode, u.UserRefreshToken,
                    u.SessionId, u.SessionKey, u.WholeLandToken,
                    u.LandSavePath, u.CurrencySavePath, u.AdvertisingId, u.LastPlayedTime
             FROM UserData u WHERE u.MayhemId IN (
                SELECT friendMayhemId FROM Friends
                WHERE ownerMayhemId = ?1 AND status = ?2)"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![owner_mayhem_id, status], |row| {
            Ok(UserRecord {
                mayhem_id: row.get(0)?,
                user_id: row.get(1)?,
                user_name: row.get(2)?,
                user_email: row.get(3)?,
                user_cred: row.get(4)?,
                user_access_token: row.get(5)?,
                user_access_code: row.get(6)?,
                user_refresh_token: row.get(7)?,
                session_id: row.get(8)?,
                session_key: row.get(9)?,
                whole_land_token: row.get(10)?,
                land_save_path: row.get(11)?,
                currency_save_path: row.get(12)?,
                advertising_id: row.get(13)?,
                last_played_time: row.get(14)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Hledání uživatele podle části jména (case-insensitive) pro
    /// friend search; vylučuje hledajícího.
    pub fn search_user_by_name(
        &self,
        username: &str,
        exclude_mayhem_id: &str,
    ) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData
             WHERE LOWER(UserName) LIKE LOWER(?1) AND MayhemId != ?2 LIMIT 1",
            params![format!("%{username}%"), exclude_mayhem_id],
        )
    }

    // --- Přátelé a pozvánky (tabulka Friends) ---

    pub fn accepted_friends_count(&self, owner_mayhem_id: &str) -> Result<i64, DbError> {
        Ok(self.lock().query_row(
            "SELECT COUNT(*) FROM Friends WHERE ownerMayhemId = ?1 AND status = 'accepted'",
            params![owner_mayhem_id],
            |row| row.get(0),
        )?)
    }

    /// Přijatí přátelé vlastníka se stránkováním (friends.controller.js).
    pub fn accepted_friends(
        &self,
        owner_mayhem_id: &str,
        start: i64,
        count: i64,
    ) -> Result<Vec<FriendEntry>, DbError> {
        self.friend_entries(
            "SELECT u.MayhemId, u.UserName, f.createdAt FROM UserData u
             INNER JOIN Friends f ON u.MayhemId = f.friendMayhemId
             WHERE f.ownerMayhemId = ?1 AND f.status = 'accepted'
             ORDER BY f.createdAt DESC LIMIT ?2 OFFSET ?3",
            params![owner_mayhem_id, count, start],
        )
    }

    /// Příchozí čekající pozvánky (owner = odesílatel).
    pub fn inbound_invitations(&self, mayhem_id: &str) -> Result<Vec<FriendEntry>, DbError> {
        self.friend_entries(
            "SELECT u.MayhemId, u.UserName, f.createdAt FROM UserData u
             INNER JOIN Friends f ON u.MayhemId = f.ownerMayhemId
             WHERE f.friendMayhemId = ?1 AND f.status = 'pending'
             ORDER BY f.createdAt DESC",
            params![mayhem_id],
        )
    }

    /// Odchozí čekající pozvánky.
    pub fn outbound_invitations(&self, mayhem_id: &str) -> Result<Vec<FriendEntry>, DbError> {
        self.friend_entries(
            "SELECT u.MayhemId, u.UserName, f.createdAt FROM UserData u
             INNER JOIN Friends f ON u.MayhemId = f.friendMayhemId
             WHERE f.ownerMayhemId = ?1 AND f.status = 'pending'
             ORDER BY f.createdAt DESC",
            params![mayhem_id],
        )
    }

    fn friend_entries(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<FriendEntry>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params, |row| {
            Ok(FriendEntry {
                mayhem_id: row.get(0)?,
                user_name: row.get(1)?,
                created_at: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
            })
        })?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    /// Přijatí přátelé s cestou k land souboru (friendData, max 50).
    pub fn accepted_friends_with_land(
        &self,
        owner_mayhem_id: &str,
    ) -> Result<Vec<(String, Option<String>)>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT f.friendMayhemId, u.LandSavePath FROM Friends f
             INNER JOIN UserData u ON u.MayhemId = f.friendMayhemId
             WHERE f.ownerMayhemId = ?1 AND f.status = 'accepted' LIMIT 50",
        )?;
        let rows = stmt.query_map(params![owner_mayhem_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn is_accepted_friend(&self, owner: &str, friend: &str) -> Result<bool, DbError> {
        let found: Option<i64> = self
            .lock()
            .query_row(
                "SELECT 1 FROM Friends WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2                  AND status = 'accepted' LIMIT 1",
                params![owner, friend],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Status vztahu owner → friend, pokud existuje.
    pub fn friend_status(&self, owner: &str, friend: &str) -> Result<Option<String>, DbError> {
        let status = self
            .lock()
            .query_row(
                "SELECT status FROM Friends WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2 LIMIT 1",
                params![owner, friend],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(status.flatten())
    }

    /// Status vztahu v obou směrech (kontrola duplicity pozvánky).
    pub fn friend_status_either_way(&self, a: &str, b: &str) -> Result<Option<String>, DbError> {
        let status = self
            .lock()
            .query_row(
                "SELECT status FROM Friends WHERE (ownerMayhemId = ?1 AND friendMayhemId = ?2)                  OR (ownerMayhemId = ?2 AND friendMayhemId = ?1) LIMIT 1",
                params![a, b],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(status.flatten())
    }

    pub fn insert_friend(
        &self,
        owner: &str,
        friend: &str,
        status: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt)              VALUES (?1, ?2, ?3, ?4)",
            params![owner, friend, status, created_at],
        )?;
        Ok(())
    }

    pub fn insert_friend_ignore(
        &self,
        owner: &str,
        friend: &str,
        status: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "INSERT OR IGNORE INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt)              VALUES (?1, ?2, ?3, ?4)",
            params![owner, friend, status, created_at],
        )?;
        Ok(())
    }

    /// Přijetí pozvánky: pending → accepted. Vrací počet změněných řádků.
    pub fn accept_invitation(&self, from: &str, to: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE Friends SET status = 'accepted'              WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2 AND status = 'pending'",
            params![from, to],
        )?)
    }

    pub fn delete_friend(&self, owner: &str, friend: &str, status: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM Friends WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2 AND status = ?3",
            params![owner, friend, status],
        )?)
    }

    /// Smazání vztahu v obou směrech (bez ohledu na status).
    pub fn delete_friend_both_ways(&self, a: &str, b: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM Friends WHERE (ownerMayhemId = ?1 AND friendMayhemId = ?2)              OR (ownerMayhemId = ?2 AND friendMayhemId = ?1)",
            params![a, b],
        )?)
    }

    // --- Auth (connect / identity, Fáze 3) ---

    /// Další volné UserId/MayhemId jako getNextUserId originálu:
    /// poslední uživatel + 1, jinak starting + 1.
    pub fn next_user_ids(
        &self,
        starting_uid: i64,
        starting_mid: &str,
    ) -> Result<(i64, String), DbError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT MayhemId, UserId FROM UserData ORDER BY UserId DESC LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((mayhem_id, user_id)) => {
                let new_uid = user_id.unwrap_or(starting_uid) + 1;
                let last_mid: i128 = mayhem_id
                    .as_deref()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| starting_mid.parse().unwrap_or(0));
                Ok((new_uid, (last_mid + 1).to_string()))
            }
            None => {
                let start_mid: i128 = starting_mid.parse().unwrap_or(0);
                Ok((starting_uid + 1, (start_mid + 1).to_string()))
            }
        }
    }

    pub fn user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserEmail = ?1 LIMIT 1",
            params![email],
        )
    }

    pub fn user_by_access_code(&self, code: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserAccessCode = ?1 LIMIT 1",
            params![code],
        )
    }

    pub fn user_by_advertising_id(
        &self,
        advertising_id: &str,
    ) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE AdvertisingId = ?1 LIMIT 1",
            params![advertising_id],
        )
    }

    pub fn update_advertising_id_by_email(
        &self,
        email: &str,
        advertising_id: &str,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET AdvertisingId = ?1 WHERE UserEmail = ?2",
            params![advertising_id, email],
        )?;
        Ok(())
    }

    pub fn update_cred_by_email(&self, email: &str, cred: i64) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET UserCred = ?1 WHERE UserEmail = ?2",
            params![cred, email],
        )?;
        Ok(())
    }

    /// Hledání person podle jména/e-mailu (identity /personas).
    /// `pattern` je LIKE vzor, pokud `wildcard`, jinak přesná shoda.
    pub fn search_personas(&self, value: &str, wildcard: bool) -> Result<Vec<UserRecord>, DbError> {
        let sql = if wildcard {
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserEmail LIKE ?1 OR UserName LIKE ?1"
        } else {
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserEmail = ?1 OR UserName = ?1"
        };
        let conn = self.lock();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![value], |row| {
            Ok(UserRecord {
                mayhem_id: row.get(0)?,
                user_id: row.get(1)?,
                user_name: row.get(2)?,
                user_email: row.get(3)?,
                user_cred: row.get(4)?,
                user_access_token: row.get(5)?,
                user_access_code: row.get(6)?,
                user_refresh_token: row.get(7)?,
                session_id: row.get(8)?,
                session_key: row.get(9)?,
                whole_land_token: row.get(10)?,
                land_save_path: row.get(11)?,
                currency_save_path: row.get(12)?,
                advertising_id: row.get(13)?,
                last_played_time: row.get(14)?,
            })
        })?;
        let mut users = Vec::new();
        for row in rows {
            users.push(row?);
        }
        Ok(users)
    }

    /// Nastaví status vztahu v obou směrech (identity confirmInvitation).
    pub fn set_friend_status_both_ways(
        &self,
        a: &str,
        b: &str,
        status: &str,
    ) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE Friends SET status = ?1
             WHERE (ownerMayhemId = ?2 AND friendMayhemId = ?3)
                OR (ownerMayhemId = ?3 AND friendMayhemId = ?2)",
            params![status, a, b],
        )?)
    }

    // --- Návštěvy přátel (friendVisitTracking.js, modul 20) ---
    // Originál tyto tabulky nikdy nevytvářel ani funkce nevolal;
    // schéma je odvozené z dotazů v friendVisitTracking.js.

    pub fn record_friend_visit(
        &self,
        visitor_mayhem_id: &str,
        owner_mayhem_id: &str,
        visit_time: i64,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "INSERT INTO FriendVisits (visitorMayhemId, landOwnerMayhemId, visitTime, actions)
             VALUES (?1, ?2, ?3, 0)
             ON CONFLICT(visitorMayhemId, landOwnerMayhemId)
             DO UPDATE SET visitTime = ?3",
            params![visitor_mayhem_id, owner_mayhem_id, visit_time],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_friend_action(
        &self,
        visitor_mayhem_id: &str,
        visitor_name: &str,
        owner_mayhem_id: &str,
        building_instance: i64,
        action_type: &str,
        is_building: bool,
        action_time: i64,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO FriendActions
             (visitorMayhemId, visitorName, landOwnerMayhemId, buildingInstance,
              actionType, actionTime, isBuilding)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                visitor_mayhem_id,
                visitor_name,
                owner_mayhem_id,
                building_instance,
                action_type,
                action_time,
                i64::from(is_building)
            ],
        )?;
        conn.execute(
            "UPDATE FriendVisits SET actions = actions + 1
             WHERE visitorMayhemId = ?1 AND landOwnerMayhemId = ?2",
            params![visitor_mayhem_id, owner_mayhem_id],
        )?;
        Ok(())
    }

    pub fn friend_visitors(
        &self,
        owner_mayhem_id: &str,
        max_results: i64,
    ) -> Result<Vec<FriendVisit>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT visitorMayhemId, visitTime, actions FROM FriendVisits
             WHERE landOwnerMayhemId = ?1 ORDER BY visitTime DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![owner_mayhem_id, max_results], |row| {
            Ok(FriendVisit {
                visitor_mayhem_id: row.get(0)?,
                visit_time: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                actions: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
            })
        })?;
        let mut visits = Vec::new();
        for row in rows {
            visits.push(row?);
        }
        Ok(visits)
    }

    pub fn friend_actions(
        &self,
        visitor_mayhem_id: Option<&str>,
        owner_mayhem_id: &str,
        max_results: i64,
    ) -> Result<Vec<FriendAction>, DbError> {
        let conn = self.lock();
        let (sql, values): (&str, Vec<rusqlite::types::Value>) = match visitor_mayhem_id {
            Some(visitor) => (
                "SELECT visitorName, buildingInstance, actionType, isBuilding, actionTime
                 FROM FriendActions
                 WHERE visitorMayhemId = ?1 AND landOwnerMayhemId = ?2
                 ORDER BY actionTime DESC LIMIT ?3",
                vec![
                    visitor.to_owned().into(),
                    owner_mayhem_id.to_owned().into(),
                    max_results.into(),
                ],
            ),
            None => (
                "SELECT visitorName, buildingInstance, actionType, isBuilding, actionTime
                 FROM FriendActions WHERE landOwnerMayhemId = ?1
                 ORDER BY actionTime DESC LIMIT ?2",
                vec![owner_mayhem_id.to_owned().into(), max_results.into()],
            ),
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
            Ok(FriendAction {
                visitor_name: row.get(0)?,
                building_instance: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                action_type: row.get(2)?,
                is_building: row.get::<_, Option<i64>>(3)?.unwrap_or(1) != 0,
                action_time: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
            })
        })?;
        let mut actions = Vec::new();
        for row in rows {
            actions.push(row?);
        }
        Ok(actions)
    }

    /// (počet akcí, čas poslední akce, počet unikátních návštěvníků)
    pub fn friend_actions_summary(
        &self,
        owner_mayhem_id: &str,
    ) -> Result<(i64, Option<i64>, i64), DbError> {
        Ok(self.lock().query_row(
            "SELECT COUNT(*), MAX(actionTime), COUNT(DISTINCT visitorMayhemId)
             FROM FriendActions WHERE landOwnerMayhemId = ?1",
            params![owner_mayhem_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )?)
    }

    pub fn clear_old_friend_visits(&self, cutoff: i64) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM FriendVisits WHERE visitTime < ?1",
            params![cutoff],
        )?)
    }

    pub fn clear_old_friend_actions(&self, cutoff: i64) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM FriendActions WHERE actionTime < ?1",
            params![cutoff],
        )?)
    }

    // --- Účty admin dashboardu (e-mail + heslo + 2FA, role) ---

    /// První (nejstarší) účet – pro setup kontrolu a pro
    /// `x-admin-key` přístup k nastavení zabezpečení.
    /// Stávající účet z doby před rolemi je díky migraci admin.
    pub fn admin_account(&self) -> Result<Option<AdminAccount>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount
             ORDER BY created_at ASC, rowid ASC LIMIT 1"
        ))?;
        Ok(stmt.query_row([], admin_account_from_row).optional()?)
    }

    pub fn admin_account_by_email(&self, email: &str) -> Result<Option<AdminAccount>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount WHERE email = ?1"
        ))?;
        Ok(stmt
            .query_row(params![email], admin_account_from_row)
            .optional()?)
    }

    /// Všechny účty dashboardu (nejstarší první), bez hashů
    /// hesel v odpovědi API – ty si hlídá volající.
    pub fn admin_accounts(&self) -> Result<Vec<AdminAccount>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount
             ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([], admin_account_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Vytvoří první admin účet, jen pokud ještě žádný
    /// neexistuje (setup při prvním spuštění). Vrací false,
    /// pokud už účet existuje – setup pak nesmí proběhnout znovu.
    pub fn create_admin_account(
        &self,
        email: &str,
        password_hash: &str,
        created_at: i64,
    ) -> Result<bool, DbError> {
        let conn = self.lock();
        let inserted = conn.execute(
            "INSERT INTO AdminAccount (email, password_hash, created_at, role)
             SELECT ?1, ?2, ?3, 'admin'
             WHERE NOT EXISTS (SELECT 1 FROM AdminAccount)",
            params![email, password_hash, created_at],
        )?;
        Ok(inserted == 1)
    }

    /// Založí pozvaný účet bez hesla (heslo si pozvaný nastaví
    /// sám přes jednorázový odkaz; v DB je jen hash tokenu).
    /// Vrací false, pokud účet s e-mailem už existuje.
    #[allow(clippy::too_many_arguments)]
    pub fn create_invited_admin_account(
        &self,
        email: &str,
        role: AdminRole,
        invite_token_hash: &str,
        invite_expires_at: i64,
        invited_by: &str,
        created_at: i64,
    ) -> Result<bool, DbError> {
        let inserted = self.lock().execute(
            "INSERT OR IGNORE INTO AdminAccount
                 (email, password_hash, created_at, role,
                  invite_token_hash, invite_expires_at, invited_by)
             VALUES (?1, '', ?2, ?3, ?4, ?5, ?6)",
            params![
                email,
                created_at,
                role.as_str(),
                invite_token_hash,
                invite_expires_at,
                invited_by
            ],
        )?;
        Ok(inserted == 1)
    }

    /// Obnoví pozvánku čekajícího účtu (nový token + expirace,
    /// případně nová role). Aktivní účet takto přepsat nejde.
    pub fn refresh_admin_invite(
        &self,
        email: &str,
        role: AdminRole,
        invite_token_hash: &str,
        invite_expires_at: i64,
        invited_by: &str,
    ) -> Result<bool, DbError> {
        let updated = self.lock().execute(
            "UPDATE AdminAccount
             SET role = ?2, invite_token_hash = ?3,
                 invite_expires_at = ?4, invited_by = ?5
             WHERE email = ?1 AND invite_token_hash IS NOT NULL",
            params![
                email,
                role.as_str(),
                invite_token_hash,
                invite_expires_at,
                invited_by
            ],
        )?;
        Ok(updated == 1)
    }

    /// Přijme pozvánku: podle hashe tokenu (nevypršelého)
    /// nastaví heslo a pozvánku spotřebuje. Vrací účet,
    /// nebo `None` pro neplatný/vypršelý/použitý token.
    /// Čtení i zápis pod jedním zámkem – token nejde použít dvakrát.
    pub fn accept_admin_invite(
        &self,
        invite_token_hash: &str,
        password_hash: &str,
        now: i64,
    ) -> Result<Option<AdminAccount>, DbError> {
        let conn = self.lock();
        let account = {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount
                 WHERE invite_token_hash = ?1 AND invite_expires_at > ?2"
            ))?;
            stmt.query_row(params![invite_token_hash, now], admin_account_from_row)
                .optional()?
        };
        let Some(account) = account else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE AdminAccount
             SET password_hash = ?2, invite_token_hash = NULL,
                 invite_expires_at = NULL
             WHERE email = ?1 AND invite_token_hash = ?3",
            params![account.email, password_hash, invite_token_hash],
        )?;
        Ok(Some(AdminAccount {
            password_hash: password_hash.to_owned(),
            invite_pending: false,
            invite_expires_at: None,
            ..account
        }))
    }

    /// Změní roli účtu. Posledního admina degradovat nejde
    /// (dashboard by zůstal bez správce).
    pub fn set_admin_role(
        &self,
        email: &str,
        role: AdminRole,
    ) -> Result<AdminAccountChange, DbError> {
        let conn = self.lock();
        let current: Option<String> = conn
            .query_row(
                "SELECT role FROM AdminAccount WHERE email = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Ok(AdminAccountChange::NotFound);
        };
        if current == "admin" && role != AdminRole::Admin {
            let admins: i64 = conn.query_row(
                "SELECT COUNT(*) FROM AdminAccount WHERE role = 'admin'",
                [],
                |row| row.get(0),
            )?;
            if admins <= 1 {
                return Ok(AdminAccountChange::LastAdmin);
            }
        }
        conn.execute(
            "UPDATE AdminAccount SET role = ?2 WHERE email = ?1",
            params![email, role.as_str()],
        )?;
        Ok(AdminAccountChange::Done)
    }

    /// Smaže jeden účet dashboardu. Posledního admina smazat
    /// nejde; moderátora i čekající pozvánku ano.
    pub fn delete_admin_account_by_email(
        &self,
        email: &str,
    ) -> Result<AdminAccountChange, DbError> {
        let conn = self.lock();
        let current: Option<String> = conn
            .query_row(
                "SELECT role FROM AdminAccount WHERE email = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Ok(AdminAccountChange::NotFound);
        };
        if current == "admin" {
            let admins: i64 = conn.query_row(
                "SELECT COUNT(*) FROM AdminAccount WHERE role = 'admin'",
                [],
                |row| row.get(0),
            )?;
            if admins <= 1 {
                return Ok(AdminAccountChange::LastAdmin);
            }
        }
        conn.execute("DELETE FROM AdminAccount WHERE email = ?1", params![email])?;
        Ok(AdminAccountChange::Done)
    }

    pub fn update_admin_password(&self, email: &str, password_hash: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE AdminAccount SET password_hash = ?2 WHERE email = ?1",
            params![email, password_hash],
        )?;
        Ok(())
    }

    /// Uloží (nepotvrzený) TOTP secret při zapínání 2FA daného účtu.
    pub fn set_admin_totp_secret(&self, email: &str, secret: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE AdminAccount SET totp_secret = ?2 WHERE email = ?1",
            params![email, secret],
        )?;
        Ok(())
    }

    /// Potvrdí zapnutí 2FA daného účtu a uloží hashe záložních
    /// kódů (JSON pole hex řetězců).
    pub fn enable_admin_totp(
        &self,
        email: &str,
        recovery_codes_hashes: &str,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE AdminAccount
             SET totp_enabled = 1, recovery_codes_hashes = ?2
             WHERE email = ?1",
            params![email, recovery_codes_hashes],
        )?;
        Ok(())
    }

    /// Vypne 2FA daného účtu a smaže secret i záložní kódy.
    pub fn disable_admin_totp(&self, email: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE AdminAccount
             SET totp_secret = NULL, totp_enabled = 0,
                 recovery_codes_hashes = NULL
             WHERE email = ?1",
            params![email],
        )?;
        Ok(())
    }

    pub fn set_admin_recovery_codes(
        &self,
        email: &str,
        recovery_codes_hashes: &str,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE AdminAccount SET recovery_codes_hashes = ?2 WHERE email = ?1",
            params![email, recovery_codes_hashes],
        )?;
        Ok(())
    }

    /// Spotřebuje záložní kód daného účtu podle hashe
    /// (jednorázový): pokud hash existuje, odstraní ho
    /// a vrátí true. Čtení i zápis pod jedním zámkem spojení.
    pub fn consume_admin_recovery_code(&self, email: &str, hash: &str) -> Result<bool, DbError> {
        let conn = self.lock();
        let stored: Option<Option<String>> = conn
            .query_row(
                "SELECT recovery_codes_hashes FROM AdminAccount WHERE email = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()?;
        let Some(Some(json)) = stored else {
            return Ok(false);
        };
        let mut hashes: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
        let Some(position) = hashes.iter().position(|h| h == hash) else {
            return Ok(false);
        };
        hashes.remove(position);
        let updated = serde_json::to_string(&hashes).unwrap_or_else(|_| "[]".to_owned());
        conn.execute(
            "UPDATE AdminAccount SET recovery_codes_hashes = ?2 WHERE email = ?1",
            params![email, updated],
        )?;
        Ok(true)
    }

    /// Smaže VŠECHNY účty dashboardu (nouzový reset přes
    /// `admin_reset` v konfiguraci při startu serveru).
    /// Dashboard pak znovu nabídne setup prvního admina.
    pub fn delete_admin_account(&self) -> Result<usize, DbError> {
        Ok(self.lock().execute("DELETE FROM AdminAccount", [])?)
    }

    // --- Ban / whitelist hráčů a přehled přihlášení ---

    /// Všechna MayhemId existujících hráčů (pro hromadné akce
    /// „všem“), seřazená podle UserId.
    pub fn all_mayhem_ids(&self) -> Result<Vec<String>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT MayhemId FROM UserData
             WHERE MayhemId IS NOT NULL AND MayhemId != ''
             ORDER BY UserId",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Ban/whitelist stav hráče; hráč bez záznamu = výchozí
    /// (nezabanovaný, mimo whitelist), takže existující databáze
    /// i noví hráči fungují beze změny.
    pub fn player_access(&self, mayhem_id: &str) -> Result<PlayerAccess, DbError> {
        let access = self
            .lock()
            .query_row(
                "SELECT mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted
                 FROM PlayerAccess WHERE mayhem_id = ?1",
                params![mayhem_id],
                |row| {
                    Ok(PlayerAccess {
                        mayhem_id: row.get(0)?,
                        banned: row.get::<_, i64>(1)? != 0,
                        ban_reason: row.get(2)?,
                        banned_at: row.get(3)?,
                        banned_by: row.get(4)?,
                        whitelisted: row.get::<_, i64>(5)? != 0,
                    })
                },
            )
            .optional()?;
        Ok(access.unwrap_or_else(|| PlayerAccess {
            mayhem_id: mayhem_id.to_owned(),
            ..Default::default()
        }))
    }

    /// Ban/whitelist stav všech hráčů se záznamem (výpis v dashboardu).
    pub fn all_player_access(&self) -> Result<Vec<PlayerAccess>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted
             FROM PlayerAccess",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PlayerAccess {
                mayhem_id: row.get(0)?,
                banned: row.get::<_, i64>(1)? != 0,
                ban_reason: row.get(2)?,
                banned_at: row.get(3)?,
                banned_by: row.get(4)?,
                whitelisted: row.get::<_, i64>(5)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Zabanuje hráče (s důvodem a autorem pro audit), nebo ban
    /// zruší (důvod/autor/čas se vyčistí). Whitelist příznak se
    /// nemění. Vrací výsledný stav.
    pub fn set_player_banned(
        &self,
        mayhem_id: &str,
        banned: bool,
        reason: &str,
        actor: &str,
        now: i64,
    ) -> Result<PlayerAccess, DbError> {
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 banned = ?2, ban_reason = ?3, banned_at = ?4,
                 banned_by = ?5, updated_at = ?6",
            params![
                mayhem_id,
                i64::from(banned),
                if banned { Some(reason) } else { None },
                if banned { Some(now) } else { None },
                if banned { Some(actor) } else { None },
                now,
            ],
        )?;
        self.player_access(mayhem_id)
    }

    /// Přidá/odebere hráče z whitelistu. Ban se nemění.
    /// Vrací výsledný stav.
    pub fn set_player_whitelisted(
        &self,
        mayhem_id: &str,
        whitelisted: bool,
        now: i64,
    ) -> Result<PlayerAccess, DbError> {
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted, updated_at)
             VALUES (?1, 0, NULL, NULL, NULL, ?2, ?3)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 whitelisted = ?2, updated_at = ?3",
            params![mayhem_id, i64::from(whitelisted), now],
        )?;
        self.player_access(mayhem_id)
    }

    /// Atomicky si nárokuje uvítací donuty hráče: `true` jen
    /// při prvním nároku (záznam v `PlayerRewards` vznikne,
    /// resp. se doplní `welcome_granted_at`), opakovaně `false`.
    /// Tabulka je aditivní – starší databáze ji nemají a schéma
    /// ji při otevření doplní, originální server ji ignoruje.
    pub fn claim_welcome_reward(&self, mayhem_id: &str, now: i64) -> Result<bool, DbError> {
        let changed = self.lock().execute(
            "INSERT INTO PlayerRewards (mayhem_id, welcome_granted_at)
             VALUES (?1, ?2)
             ON CONFLICT(mayhem_id) DO UPDATE SET welcome_granted_at = ?2
             WHERE PlayerRewards.welcome_granted_at IS NULL",
            params![mayhem_id, now],
        )?;
        Ok(changed > 0)
    }

    /// Uvolní nárok na uvítací donuty (když připsání selhalo),
    /// aby šly připsat při dalším pokusu.
    pub fn release_welcome_reward(&self, mayhem_id: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE PlayerRewards SET welcome_granted_at = NULL WHERE mayhem_id = ?1",
            params![mayhem_id],
        )?;
        Ok(())
    }

    /// Atomicky si nárokuje denní odměnu za den `day`
    /// (`YYYY-MM-DD`, UTC): `Some(předchozí_den)` při prvním
    /// nároku daný den (předchozí hodnota pro případné
    /// uvolnění), `None`, když už hráč dnes (nebo později)
    /// odměnu nárokoval – opakované přihlášení nezdvojuje.
    pub fn claim_daily_reward(
        &self,
        mayhem_id: &str,
        day: &str,
    ) -> Result<Option<Option<String>>, DbError> {
        let conn = self.lock();
        let previous: Option<Option<String>> = conn
            .query_row(
                "SELECT last_daily_reward_day FROM PlayerRewards WHERE mayhem_id = ?1",
                params![mayhem_id],
                |row| row.get(0),
            )
            .optional()?;
        match &previous {
            Some(Some(last)) if last.as_str() >= day => return Ok(None),
            _ => {}
        }
        conn.execute(
            "INSERT INTO PlayerRewards (mayhem_id, last_daily_reward_day)
             VALUES (?1, ?2)
             ON CONFLICT(mayhem_id) DO UPDATE SET last_daily_reward_day = ?2",
            params![mayhem_id, day],
        )?;
        Ok(Some(previous.flatten()))
    }

    /// Uvolní nárok na denní odměnu (když připsání selhalo):
    /// vrátí evidenci na předchozí den, jen pokud mezitím
    /// nepřibyl novější nárok.
    pub fn release_daily_reward(
        &self,
        mayhem_id: &str,
        day: &str,
        previous: Option<&str>,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE PlayerRewards SET last_daily_reward_day = ?3
             WHERE mayhem_id = ?1 AND last_daily_reward_day = ?2",
            params![mayhem_id, day, previous],
        )?;
        Ok(())
    }

    /// Poslední den denní odměny hráče (`YYYY-MM-DD`, UTC),
    /// pokud nějakou dostal. Pro testy a přehled.
    pub fn last_daily_reward_day(&self, mayhem_id: &str) -> Result<Option<String>, DbError> {
        let day = self
            .lock()
            .query_row(
                "SELECT last_daily_reward_day FROM PlayerRewards WHERE mayhem_id = ?1",
                params![mayhem_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(day.flatten())
    }

    /// Hráči pro žebříček: jméno, MayhemId a cesta k landu
    /// (MayhemId/cesta jsou jen pro interní načtení úrovně,
    /// do žebříčku se nikdy neposílají). Jen hráči se jménem.
    pub fn leaderboard_players(&self) -> Result<Vec<(String, String, Option<String>)>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT UserName, MayhemId, LandSavePath FROM UserData
             WHERE UserName IS NOT NULL AND TRIM(UserName) != ''
               AND MayhemId IS NOT NULL AND MayhemId != ''",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Zapíše přihlášení hráče do hry (connect auth/token):
    /// kdy, kdo (MayhemId/UserId/jméno), IP pokud je známá,
    /// metoda a výsledek (`ok` / `banned` / `not_whitelisted`).
    /// Nikdy tokeny ani hesla. Drží se posledních
    /// [`PLAYER_LOGINS_KEEP`] záznamů, starší se při zápisu mažou.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_player_login(
        &self,
        mayhem_id: &str,
        user_id: Option<i64>,
        user_name: Option<&str>,
        ip: &str,
        method: &str,
        result: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO PlayerLogins
                 (mayhem_id, user_id, user_name, ip, method, result, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                mayhem_id, user_id, user_name, ip, method, result, created_at
            ],
        )?;
        conn.execute(
            "DELETE FROM PlayerLogins
             WHERE id NOT IN (
                 SELECT id FROM PlayerLogins ORDER BY id DESC LIMIT ?1
             )",
            params![PLAYER_LOGINS_KEEP],
        )?;
        Ok(())
    }

    /// Posledních `limit` přihlášení, nejnovější první;
    /// `mayhem_id` volitelně filtruje na jednoho hráče.
    pub fn list_player_logins(
        &self,
        limit: i64,
        mayhem_id: Option<&str>,
    ) -> Result<Vec<PlayerLogin>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, mayhem_id, user_id, user_name, ip, method, result, created_at
             FROM PlayerLogins
             WHERE ?1 IS NULL OR mayhem_id = ?1
             ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![mayhem_id, limit.clamp(1, 1000)], |row| {
            Ok(PlayerLogin {
                id: row.get(0)?,
                mayhem_id: row.get(1)?,
                user_id: row.get(2)?,
                user_name: row.get(3)?,
                ip: row.get(4)?,
                method: row.get(5)?,
                result: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // --- Audit log admin akcí ---

    /// Zapíše záznam do audit logu: kdo (`actor` – e-mail
    /// účtu, `x-admin-key`, nebo `system`), s jakou rolí
    /// (`role` – `admin`/`moderator`/`system`), co (`action`),
    /// kdy (`created_at`, unix sekundy) a detail bez citlivých
    /// dat (nikdy hesla, kódy ani secrety – hlídají volající).
    /// Drží se posledních [`AUDIT_LOG_KEEP`] záznamů, aby
    /// tabulka nerostla donekonečna.
    pub fn insert_audit_log(
        &self,
        actor: &str,
        role: &str,
        action: &str,
        detail: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO AdminAuditLog (actor, role, action, detail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![actor, role, action, detail, created_at],
        )?;
        conn.execute(
            "DELETE FROM AdminAuditLog
             WHERE id NOT IN (
                 SELECT id FROM AdminAuditLog ORDER BY id DESC LIMIT ?1
             )",
            params![AUDIT_LOG_KEEP],
        )?;
        Ok(())
    }

    /// Posledních `limit` záznamů audit logu, nejnovější první.
    pub fn list_audit_log(&self, limit: i64) -> Result<Vec<AuditEntry>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, actor, role, action, detail, created_at
             FROM AdminAuditLog ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.clamp(1, 1000)], |row| {
            Ok(AuditEntry {
                id: row.get(0)?,
                actor: row.get(1)?,
                role: row.get(2)?,
                action: row.get(3)?,
                detail: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // --- Plánované eventy (tabulka EventSchedule) ---

    /// Vytvoří naplánovaný event: v okně `starts_at`..`ends_at`
    /// (unix sekundy) se automaticky použije `lobby_time_ms`
    /// jako herní čas. Vrací id nového záznamu.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_event_schedule(
        &self,
        name: &str,
        lobby_time_ms: i64,
        starts_at: i64,
        ends_at: i64,
        created_by: &str,
        now: i64,
    ) -> Result<i64, DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO EventSchedule
                 (name, lobby_time_ms, starts_at, ends_at, enabled,
                  created_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?6)",
            params![name, lobby_time_ms, starts_at, ends_at, created_by, now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Všechny naplánované eventy, seřazené podle začátku.
    pub fn list_event_schedules(&self) -> Result<Vec<EventSchedule>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, lobby_time_ms, starts_at, ends_at, enabled,
                    created_by, created_at, updated_at
             FROM EventSchedule ORDER BY starts_at, id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(EventSchedule {
                id: row.get(0)?,
                name: row.get(1)?,
                lobby_time_ms: row.get(2)?,
                starts_at: row.get(3)?,
                ends_at: row.get(4)?,
                enabled: row.get::<_, i64>(5)? != 0,
                created_by: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn delete_event_schedule(&self, id: i64) -> Result<usize, DbError> {
        Ok(self
            .lock()
            .execute("DELETE FROM EventSchedule WHERE id = ?1", params![id])?)
    }

    pub fn set_event_schedule_enabled(
        &self,
        id: i64,
        enabled: bool,
        now: i64,
    ) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE EventSchedule SET enabled = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(enabled), now, id],
        )?)
    }

    // --- Statistiky pro dashboard ---

    /// Denní statistiky za posledních `days` dní (včetně dneška,
    /// dny v UTC): aktivní hráči = počet různých MayhemId
    /// s úspěšným přihlášením (`PlayerLogins`, result `ok`)
    /// v daný den, nové účty = účty s `CreatedAt` v daný den
    /// (starší účty bez `CreatedAt` se nepočítají a hlásí se
    /// zvlášť jako `unknown_created_accounts`).
    pub fn daily_stats(&self, days: i64, now: i64) -> Result<DashboardStats, DbError> {
        let days = days.clamp(1, 366);
        let today_start = now.div_euclid(86_400) * 86_400;
        let first_day = today_start - (days - 1) * 86_400;
        let end_exclusive = today_start + 86_400;
        let mut series: Vec<DailyStat> = (0..days)
            .map(|i| DailyStat {
                day_start: first_day + i * 86_400,
                active_players: 0,
                new_accounts: 0,
            })
            .collect();
        let conn = self.lock();
        // Aktivní hráči: unikátní MayhemId na den i za celé období.
        let mut per_day: Vec<std::collections::HashSet<String>> =
            (0..days).map(|_| Default::default()).collect();
        let mut distinct_active: std::collections::HashSet<String> = Default::default();
        {
            let mut stmt = conn.prepare(
                "SELECT mayhem_id, created_at FROM PlayerLogins
                 WHERE result = 'ok' AND created_at >= ?1 AND created_at < ?2",
            )?;
            let rows = stmt.query_map(params![first_day, end_exclusive], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (mayhem_id, created_at) = row?;
                let index = ((created_at - first_day) / 86_400) as usize;
                if index < per_day.len() {
                    per_day[index].insert(mayhem_id.clone());
                }
                distinct_active.insert(mayhem_id);
            }
        }
        for (stat, players) in series.iter_mut().zip(per_day.iter()) {
            stat.active_players = players.len() as i64;
        }
        // Nové účty podle CreatedAt.
        {
            let mut stmt = conn.prepare(
                "SELECT CreatedAt FROM UserData
                 WHERE CreatedAt IS NOT NULL AND CreatedAt >= ?1 AND CreatedAt < ?2",
            )?;
            let rows = stmt.query_map(params![first_day, end_exclusive], |row| {
                row.get::<_, i64>(0)
            })?;
            for row in rows {
                let created_at = row?;
                let index = ((created_at - first_day) / 86_400) as usize;
                if index < series.len() {
                    series[index].new_accounts += 1;
                }
            }
        }
        let total_users: i64 =
            conn.query_row("SELECT COUNT(*) FROM UserData", [], |row| row.get(0))?;
        let unknown_created_accounts: i64 = conn.query_row(
            "SELECT COUNT(*) FROM UserData WHERE CreatedAt IS NULL",
            [],
            |row| row.get(0),
        )?;
        Ok(DashboardStats {
            series,
            distinct_active_players: distinct_active.len() as i64,
            total_users,
            unknown_created_accounts,
        })
    }
}

/// Naplánovaný event (tabulka EventSchedule): v okně
/// `starts_at`..`ends_at` (unix sekundy) se jako herní čas
/// (lobby/time) automaticky použije `lobby_time_ms`.
#[derive(Debug, Clone, PartialEq)]
pub struct EventSchedule {
    pub id: i64,
    /// Popisek od admina (může být prázdný).
    pub name: String,
    /// Herní čas eventu v milisekundách (jako ruční lobbyTime).
    pub lobby_time_ms: i64,
    /// Začátek okna, unix sekundy.
    pub starts_at: i64,
    /// Konec okna (výlučně), unix sekundy.
    pub ends_at: i64,
    pub enabled: bool,
    /// Kdo plán vytvořil (e-mail admina, nebo `x-admin-key`).
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Jeden den statistik dashboardu (den začíná o půlnoci UTC).
#[derive(Debug, Clone, PartialEq)]
pub struct DailyStat {
    /// Začátek dne, unix sekundy (UTC).
    pub day_start: i64,
    /// Různí hráči s úspěšným přihlášením v daný den.
    pub active_players: i64,
    /// Účty vzniklé v daný den (podle `UserData.CreatedAt`).
    pub new_accounts: i64,
}

/// Denní statistiky + souhrny pro dashboard (viz
/// [`Database::daily_stats`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DashboardStats {
    pub series: Vec<DailyStat>,
    /// Různí aktivní hráči za celé období.
    pub distinct_active_players: i64,
    pub total_users: i64,
    /// Účty bez známého data vzniku (starší než CreatedAt).
    pub unknown_created_accounts: i64,
}

/// Kolik záznamů přehledu přihlášení se drží (starší se při
/// zápisu mažou, stejně jako audit log).
pub const PLAYER_LOGINS_KEEP: i64 = 10_000;

/// Ban/whitelist stav hráče (tabulka PlayerAccess). Hráč bez
/// záznamu má výchozí hodnoty: nezabanovaný, mimo whitelist.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerAccess {
    pub mayhem_id: String,
    pub banned: bool,
    /// Důvod banu zadaný adminem (zobrazí se hráči při odmítnutí).
    pub ban_reason: Option<String>,
    /// Unix sekundy banu.
    pub banned_at: Option<i64>,
    /// Kdo banoval (e-mail admina, nebo `x-admin-key`).
    pub banned_by: Option<String>,
    pub whitelisted: bool,
}

/// Řádek tabulky PlayerLogins – jedno přihlášení hráče do hry.
/// Bez citlivých dat (žádné tokeny/hesla).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerLogin {
    pub id: i64,
    pub mayhem_id: String,
    pub user_id: Option<i64>,
    pub user_name: Option<String>,
    /// IP klienta, pokud je známá (jinak prázdná).
    pub ip: String,
    /// `connect_auth` / `connect_token` / `connect_tokeninfo`.
    pub method: String,
    /// `ok` / `banned` / `not_whitelisted`.
    pub result: String,
    /// Unix sekundy.
    pub created_at: i64,
}

/// Kolik záznamů audit logu se drží (starší se při zápisu mažou).
pub const AUDIT_LOG_KEEP: i64 = 10_000;

/// Řádek tabulky AdminAuditLog – jedna významná admin akce.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEntry {
    pub id: i64,
    /// E-mail účtu, `x-admin-key` pro API klienty, nebo `system`.
    pub actor: String,
    /// Role aktéra v době akce (`admin`/`moderator`/`system`;
    /// prázdné u záznamů před zavedením rolí).
    pub role: String,
    pub action: String,
    /// Detail bez citlivých dat (nikdy hesla/kódy/secrety).
    pub detail: String,
    /// Unix sekundy.
    pub created_at: i64,
}

/// Výsledek změny role / smazání účtu dashboardu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminAccountChange {
    Done,
    NotFound,
    /// Posledního admina nelze degradovat ani smazat.
    LastAdmin,
}

/// Sloupce účtu dashboardu pro SELECTy (pořadí musí sedět
/// s [`admin_account_from_row`]).
const ADMIN_ACCOUNT_COLUMNS: &str = "email, password_hash, totp_secret, totp_enabled, \
    recovery_codes_hashes, created_at, role, invite_token_hash, \
    invite_expires_at, invited_by";

fn admin_account_from_row(row: &rusqlite::Row<'_>) -> Result<AdminAccount, rusqlite::Error> {
    Ok(AdminAccount {
        email: row.get(0)?,
        password_hash: row.get(1)?,
        totp_secret: row.get(2)?,
        totp_enabled: row.get::<_, i64>(3)? != 0,
        recovery_codes_hashes: row.get(4)?,
        created_at: row.get(5)?,
        // Neznámá role v DB = nejmenší oprávnění.
        role: AdminRole::parse(&row.get::<_, String>(6)?).unwrap_or(AdminRole::Moderator),
        invite_pending: row.get::<_, Option<String>>(7)?.is_some(),
        invite_expires_at: row.get(8)?,
        invited_by: row.get(9)?,
    })
}

/// Řádek tabulky AdminAccount – účet admin dashboardu.
/// Heslo je jen argon2 hash (u čekající pozvánky prázdné),
/// záložní kódy jen SHA-256 hashe (JSON pole), TOTP secret
/// base32. Hash pozvánkového tokenu se ven nevystavuje,
/// jen příznak `invite_pending`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminAccount {
    pub email: String,
    pub password_hash: String,
    pub totp_secret: Option<String>,
    pub totp_enabled: bool,
    pub recovery_codes_hashes: Option<String>,
    /// Unix sekundy vytvoření účtu.
    pub created_at: i64,
    pub role: AdminRole,
    /// Účet čeká na přijetí pozvánky (nemá heslo, nejde se
    /// přihlásit, dokud si ho přes jednorázový odkaz nenastaví).
    pub invite_pending: bool,
    pub invite_expires_at: Option<i64>,
    pub invited_by: Option<String>,
}

/// Řádek tabulky FriendVisits (modul 20).
#[derive(Debug, Clone, PartialEq)]
pub struct FriendVisit {
    pub visitor_mayhem_id: String,
    pub visit_time: i64,
    pub actions: i64,
}

/// Řádek tabulky FriendActions (modul 20).
#[derive(Debug, Clone, PartialEq)]
pub struct FriendAction {
    pub visitor_name: Option<String>,
    pub building_instance: i64,
    pub action_type: Option<String>,
    pub is_building: bool,
    pub action_time: i64,
}

/// Řádek seznamu přátel/pozvánek (join UserData + Friends).
#[derive(Debug, Clone, PartialEq)]
pub struct FriendEntry {
    pub mayhem_id: Option<String>,
    pub user_name: Option<String>,
    /// Unix sekundy (Friends.createdAt).
    pub created_at: i64,
}

/// Schéma totožné s `setup.js` originálu (včetně názvů indexů).
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS UserData (
    MayhemId TEXT UNIQUE,
    UserId INT UNIQUE,
    UserName TEXT UNIQUE,
    UserEmail TEXT UNIQUE,
    UserCred INT,
    UserAccessToken TEXT UNIQUE,
    UserAccessCode TEXT UNIQUE,
    UserRefreshToken TEXT UNIQUE,
    SessionId TEXT UNIQUE,
    SessionKey TEXT UNIQUE,
    WholeLandToken TEXT,
    LandSavePath TEXT,
    CurrencySavePath TEXT,
    AdvertisingId TEXT,
    LastPlayedTime INTEGER,
    CreatedAt INTEGER
);
CREATE INDEX IF NOT EXISTS idx_userid ON UserData(UserId);
CREATE INDEX IF NOT EXISTS idx_mayhemid ON UserData(MayhemId);
CREATE INDEX IF NOT EXISTS idx_last_played_time ON UserData(LastPlayedTime);
CREATE TABLE IF NOT EXISTS Friends (
    ownerMayhemId TEXT,
    friendMayhemId TEXT,
    status TEXT,
    createdAt INTEGER
);
CREATE INDEX IF NOT EXISTS idx_friends_owner_status ON Friends(ownerMayhemId, status);
CREATE INDEX IF NOT EXISTS idx_friends_friend_status ON Friends(friendMayhemId, status);
CREATE INDEX IF NOT EXISTS idx_friends_created ON Friends(createdAt);
CREATE TABLE IF NOT EXISTS FriendVisits (
    visitorMayhemId TEXT,
    landOwnerMayhemId TEXT,
    visitTime INTEGER,
    actions INTEGER DEFAULT 0,
    PRIMARY KEY (visitorMayhemId, landOwnerMayhemId)
);
CREATE INDEX IF NOT EXISTS idx_friendvisits_owner ON FriendVisits(landOwnerMayhemId, visitTime);
CREATE TABLE IF NOT EXISTS FriendActions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    visitorMayhemId TEXT,
    visitorName TEXT,
    landOwnerMayhemId TEXT,
    buildingInstance INTEGER,
    actionType TEXT,
    actionTime INTEGER,
    isBuilding INTEGER DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_friendactions_owner ON FriendActions(landOwnerMayhemId, actionTime);
CREATE INDEX IF NOT EXISTS idx_friendactions_visitor ON FriendActions(visitorMayhemId, landOwnerMayhemId);
CREATE TABLE IF NOT EXISTS AdminAccount (
    email TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    totp_secret TEXT,
    totp_enabled INTEGER NOT NULL DEFAULT 0,
    recovery_codes_hashes TEXT,
    created_at INTEGER NOT NULL,
    role TEXT NOT NULL DEFAULT 'admin',
    invite_token_hash TEXT,
    invite_expires_at INTEGER,
    invited_by TEXT
);
CREATE TABLE IF NOT EXISTS AdminAuditLog (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    actor TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT '',
    action TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_admin_audit_log_created
    ON AdminAuditLog(created_at DESC, id DESC);
CREATE TABLE IF NOT EXISTS PlayerAccess (
    mayhem_id TEXT PRIMARY KEY,
    banned INTEGER NOT NULL DEFAULT 0,
    ban_reason TEXT,
    banned_at INTEGER,
    banned_by TEXT,
    whitelisted INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS PlayerLogins (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    mayhem_id TEXT NOT NULL,
    user_id INTEGER,
    user_name TEXT,
    ip TEXT NOT NULL DEFAULT '',
    method TEXT NOT NULL,
    result TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_player_logins_created
    ON PlayerLogins(created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_player_logins_mayhem
    ON PlayerLogins(mayhem_id, id DESC);
CREATE TABLE IF NOT EXISTS EventSchedule (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL DEFAULT '',
    lobby_time_ms INTEGER NOT NULL,
    starts_at INTEGER NOT NULL,
    ends_at INTEGER NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_by TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_event_schedule_window
    ON EventSchedule(enabled, starts_at, ends_at);
CREATE TABLE IF NOT EXISTS PlayerRewards (
    mayhem_id TEXT PRIMARY KEY,
    welcome_granted_at INTEGER,
    last_daily_reward_day TEXT
);
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_and_user_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        db.ping().unwrap();
        assert_eq!(db.user_count().unwrap(), 0);

        let user = UserRecord {
            mayhem_id: Some("3042000000000000".to_owned()),
            user_id: Some(1_000_000_000_000),
            user_name: Some("homer".to_owned()),
            last_played_time: Some(1_700_000_000_000),
            ..Default::default()
        };
        db.insert_user(&user).unwrap();
        assert_eq!(db.user_count().unwrap(), 1);
        assert_eq!(
            db.user_by_mayhem_id("3042000000000000").unwrap(),
            Some(user)
        );
        assert_eq!(db.user_by_mayhem_id("neexistuje").unwrap(), None);
    }

    #[test]
    fn audit_log_roundtrip_newest_first() {
        let db = Database::open_in_memory().unwrap();
        assert!(db.list_audit_log(10).unwrap().is_empty());
        db.insert_audit_log("admin@example.com", "admin", "login", "", 1_700_000_000)
            .unwrap();
        db.insert_audit_log(
            "x-admin-key",
            "admin",
            "backup_create",
            "backup-1.zip",
            1_700_000_060,
        )
        .unwrap();
        let entries = db.list_audit_log(10).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].action, "backup_create");
        assert_eq!(entries[0].actor, "x-admin-key");
        assert_eq!(entries[0].role, "admin");
        assert_eq!(entries[1].role, "admin");
        assert_eq!(entries[0].detail, "backup-1.zip");
        assert_eq!(entries[1].action, "login");
        assert_eq!(db.list_audit_log(1).unwrap().len(), 1);
    }

    #[test]
    fn player_access_ban_whitelist_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        // Hráč bez záznamu: výchozí stav, přihlášení nic nebrání.
        let access = db.player_access("111").unwrap();
        assert!(!access.banned && !access.whitelisted);

        let access = db
            .set_player_whitelisted("111", true, 1_700_000_000)
            .unwrap();
        assert!(access.whitelisted && !access.banned);

        let access = db
            .set_player_banned("111", true, "podvádění", "admin@example.com", 1_700_000_060)
            .unwrap();
        assert!(access.banned);
        assert_eq!(access.ban_reason.as_deref(), Some("podvádění"));
        assert_eq!(access.banned_by.as_deref(), Some("admin@example.com"));
        assert!(access.whitelisted, "ban nesmí smazat whitelist");

        let access = db
            .set_player_banned("111", false, "", "admin@example.com", 1_700_000_120)
            .unwrap();
        assert!(!access.banned);
        assert_eq!(access.ban_reason, None);
        assert!(access.whitelisted);
        assert_eq!(db.all_player_access().unwrap().len(), 1);
    }

    #[test]
    fn player_logins_roundtrip_and_filter() {
        let db = Database::open_in_memory().unwrap();
        db.insert_player_login(
            "111",
            Some(1001),
            Some("Homer"),
            "127.0.0.1",
            "connect_auth",
            "ok",
            1_700_000_000,
        )
        .unwrap();
        db.insert_player_login(
            "222",
            Some(1002),
            Some("Marge"),
            "",
            "connect_token",
            "banned",
            1_700_000_060,
        )
        .unwrap();
        let all = db.list_player_logins(10, None).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].mayhem_id, "222");
        assert_eq!(all[0].result, "banned");
        let filtered = db.list_player_logins(10, Some("111")).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].ip, "127.0.0.1");
        assert_eq!(db.list_player_logins(1, None).unwrap().len(), 1);
    }

    #[test]
    fn event_schedule_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        assert!(db.list_event_schedules().unwrap().is_empty());
        let id = db
            .insert_event_schedule(
                "Halloween",
                1_700_000_000_000,
                1_800_000_000,
                1_800_086_400,
                "admin@example.com",
                1_700_000_000,
            )
            .unwrap();
        let schedules = db.list_event_schedules().unwrap();
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].id, id);
        assert_eq!(schedules[0].name, "Halloween");
        assert!(schedules[0].enabled);
        assert_eq!(
            db.set_event_schedule_enabled(id, false, 1_700_000_060)
                .unwrap(),
            1
        );
        assert!(!db.list_event_schedules().unwrap()[0].enabled);
        assert_eq!(db.delete_event_schedule(id).unwrap(), 1);
        assert_eq!(db.delete_event_schedule(id).unwrap(), 0);
        assert!(db.list_event_schedules().unwrap().is_empty());
    }

    #[test]
    fn daily_stats_active_and_new_accounts() {
        let db = Database::open_in_memory().unwrap();
        // now = 2023-11-14T22:13:20Z; dnešek (UTC) začíná 1699920000.
        let now = 1_700_000_000;
        let today = 1_699_920_000;
        for (mayhem_id, user_id, created_at) in [
            ("111", 1001, Some(today + 3600)),
            ("222", 1002, Some(today - 86_400 + 3600)),
            ("333", 1003, None), // starší účet bez data vzniku
        ] {
            db.insert_user(&UserRecord {
                mayhem_id: Some(mayhem_id.to_owned()),
                user_id: Some(user_id),
                ..Default::default()
            })
            .unwrap();
            db.update_user_created_at(mayhem_id, created_at).unwrap();
        }
        // Aktivní: 111 dvakrát dnes (počítá se jednou), 222 dnes
        // i včera, odmítnuté přihlášení 333 se nepočítá.
        for (mayhem_id, result, at) in [
            ("111", "ok", today + 100),
            ("111", "ok", today + 200),
            ("222", "ok", today + 300),
            ("222", "ok", today - 86_400 + 300),
            ("333", "banned", today + 400),
            ("111", "ok", today - 20 * 86_400), // mimo 14denní okno
        ] {
            db.insert_player_login(mayhem_id, None, None, "", "connect_auth", result, at)
                .unwrap();
        }
        let stats = db.daily_stats(14, now).unwrap();
        assert_eq!(stats.series.len(), 14);
        assert_eq!(stats.series[13].day_start, today);
        assert_eq!(stats.series[13].active_players, 2);
        assert_eq!(stats.series[13].new_accounts, 1);
        assert_eq!(stats.series[12].active_players, 1);
        assert_eq!(stats.series[12].new_accounts, 1);
        assert_eq!(stats.series[0].active_players, 0);
        assert_eq!(stats.distinct_active_players, 2);
        assert_eq!(stats.total_users, 3);
        assert_eq!(stats.unknown_created_accounts, 1);
        assert_eq!(db.daily_stats(30, now).unwrap().series.len(), 30);
    }

    #[test]
    fn file_database_uses_wal() {
        let dir = std::env::temp_dir().join(format!("gsr-db-{}", uuid::Uuid::new_v4()));
        let path = dir.join("data/users.db");
        let db = Database::open(&path).unwrap();
        assert_eq!(db.journal_mode().unwrap().to_lowercase(), "wal");
        drop(db);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn admin_accounts_roles_invite_and_last_admin_guard() {
        let db = Database::open_in_memory().unwrap();
        // Setup vytvoří prvního admina; druhý setup neprojde.
        assert!(
            db.create_admin_account("a@example.com", "hash-a", 100)
                .unwrap()
        );
        assert!(
            !db.create_admin_account("b@example.com", "hash-b", 101)
                .unwrap()
        );
        let first = db.admin_account().unwrap().unwrap();
        assert_eq!(first.email, "a@example.com");
        assert_eq!(first.role, AdminRole::Admin);
        assert!(!first.invite_pending);

        // Pozvánka moderátora: bez hesla, duplicitní e-mail neprojde.
        assert!(
            db.create_invited_admin_account(
                "m@example.com",
                AdminRole::Moderator,
                "hash-tokenu",
                1_000,
                "a@example.com",
                102,
            )
            .unwrap()
        );
        assert!(
            !db.create_invited_admin_account(
                "m@example.com",
                AdminRole::Admin,
                "jiny",
                1_000,
                "a@example.com",
                103,
            )
            .unwrap()
        );
        let pending = db.admin_account_by_email("m@example.com").unwrap().unwrap();
        assert!(pending.invite_pending);
        assert_eq!(pending.password_hash, "");
        assert_eq!(pending.role, AdminRole::Moderator);
        assert_eq!(pending.invited_by.as_deref(), Some("a@example.com"));

        // Vypršelý / špatný token pozvánku nepřijme, platný ano
        // a podruhé už ne (jednorázový).
        assert!(
            db.accept_admin_invite("hash-tokenu", "hash-m", 1_001)
                .unwrap()
                .is_none()
        );
        assert!(
            db.accept_admin_invite("spatny", "hash-m", 500)
                .unwrap()
                .is_none()
        );
        let accepted = db
            .accept_admin_invite("hash-tokenu", "hash-m", 500)
            .unwrap()
            .unwrap();
        assert_eq!(accepted.email, "m@example.com");
        assert!(!accepted.invite_pending);
        assert!(
            db.accept_admin_invite("hash-tokenu", "hash-x", 500)
                .unwrap()
                .is_none()
        );
        // Aktivní účet nejde "znovu pozvat" (přepsat heslo).
        assert!(
            !db.refresh_admin_invite(
                "m@example.com",
                AdminRole::Admin,
                "novy",
                2_000,
                "a@example.com"
            )
            .unwrap()
        );

        // Posledního admina nelze degradovat ani smazat.
        assert_eq!(
            db.set_admin_role("a@example.com", AdminRole::Moderator)
                .unwrap(),
            AdminAccountChange::LastAdmin
        );
        assert_eq!(
            db.delete_admin_account_by_email("a@example.com").unwrap(),
            AdminAccountChange::LastAdmin
        );
        assert_eq!(
            db.set_admin_role("neexistuje@example.com", AdminRole::Admin)
                .unwrap(),
            AdminAccountChange::NotFound
        );
        // Po povýšení moderátora už degradace/smazání jde.
        assert_eq!(
            db.set_admin_role("m@example.com", AdminRole::Admin)
                .unwrap(),
            AdminAccountChange::Done
        );
        assert_eq!(
            db.set_admin_role("a@example.com", AdminRole::Moderator)
                .unwrap(),
            AdminAccountChange::Done
        );
        assert_eq!(db.admin_accounts().unwrap().len(), 2);
        assert_eq!(
            db.delete_admin_account_by_email("a@example.com").unwrap(),
            AdminAccountChange::Done
        );
        assert_eq!(db.admin_accounts().unwrap().len(), 1);
    }

    #[test]
    fn old_database_migrates_existing_account_to_admin() {
        // Databáze před rolemi: AdminAccount/AdminAuditLog bez
        // nových sloupců, jeden účet s 2FA.
        let dir = std::env::temp_dir().join(format!("gsr-db-mig-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("users.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE AdminAccount (
                     email TEXT NOT NULL UNIQUE,
                     password_hash TEXT NOT NULL,
                     totp_secret TEXT,
                     totp_enabled INTEGER NOT NULL DEFAULT 0,
                     recovery_codes_hashes TEXT,
                     created_at INTEGER NOT NULL
                 );
                 CREATE TABLE AdminAuditLog (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     actor TEXT NOT NULL,
                     action TEXT NOT NULL,
                     detail TEXT NOT NULL DEFAULT '',
                     created_at INTEGER NOT NULL
                 );
                 INSERT INTO AdminAccount VALUES
                     ('old@example.com', 'hash', 'SECRET', 1, '[\"x\"]', 42);
                 INSERT INTO AdminAuditLog (actor, action, detail, created_at)
                     VALUES ('old@example.com', 'admin_login', '', 43);",
            )
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        let account = db.admin_account().unwrap().unwrap();
        assert_eq!(account.email, "old@example.com");
        assert_eq!(
            account.role,
            AdminRole::Admin,
            "stávající účet = první admin"
        );
        assert!(account.totp_enabled);
        assert_eq!(account.totp_secret.as_deref(), Some("SECRET"));
        assert!(!account.invite_pending);
        let audit = db.list_audit_log(10).unwrap();
        assert_eq!(audit[0].actor, "old@example.com");
        assert_eq!(audit[0].role, "", "starý záznam bez role");
        // Migrace je idempotentní (druhé otevření).
        drop(db);
        let db = Database::open(&path).unwrap();
        assert_eq!(db.admin_accounts().unwrap().len(), 1);
        drop(db);
        std::fs::remove_dir_all(dir).ok();
    }
}
