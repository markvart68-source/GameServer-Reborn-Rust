//! Správa aktivních hráčských sessions.
//!
//! Náhrada za `src/lib/sessionManager.js` originálu: session vyprší po
//! 5 minutách neaktivity, staré sessions se čistí každou minutu.
//! Nejde o cookie sessions pro prohlížeč (tower-sessions), ale o herní
//! přítomnost hráčů, proto vlastní lehký správce nad `RwLock<HashMap>`.

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

pub const DEFAULT_SESSION_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub session_id: String,
    pub user_id: String,
    pub mayhem_id: String,
    pub hostname: String,
    pub username: Option<String>,
    pub visiting_friend_id: Option<String>,
    pub connected_at: Instant,
    pub last_active: Instant,
}

impl Session {
    pub fn seconds_active(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.connected_at).as_secs()
    }

    pub fn last_activity_seconds_ago(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.last_active).as_secs()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionStatistics {
    pub total_active: usize,
    pub average_session_length_secs: u64,
    pub longest_session_secs: u64,
    pub shortest_session_secs: u64,
    pub server_distribution: HashMap<String, usize>,
}

pub struct SessionManager {
    sessions: RwLock<HashMap<String, Session>>,
    timeout: Duration,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new(DEFAULT_SESSION_TIMEOUT)
    }
}

impl SessionManager {
    pub fn new(timeout: Duration) -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
            timeout,
        }
    }

    /// Zaregistruje nebo obnoví session hráče. Vrací `false` pro prázdné
    /// `user_id`/`mayhem_id` (stejně jako originál). Při obnově zachová
    /// původní `session_id` a čas připojení.
    pub fn track_session(
        &self,
        user_id: &str,
        mayhem_id: &str,
        hostname: &str,
        username: Option<String>,
    ) -> bool {
        self.track_session_at(user_id, mayhem_id, hostname, username, Instant::now())
    }

    fn track_session_at(
        &self,
        user_id: &str,
        mayhem_id: &str,
        hostname: &str,
        username: Option<String>,
        now: Instant,
    ) -> bool {
        if user_id.is_empty() || mayhem_id.is_empty() {
            return false;
        }
        let mut sessions = self.sessions.write().expect("session zámek je otrávený");
        match sessions.get_mut(user_id) {
            Some(existing) => {
                existing.mayhem_id = mayhem_id.to_owned();
                existing.hostname = hostname.to_owned();
                if username.is_some() {
                    existing.username = username;
                }
                existing.last_active = now;
                tracing::debug!(user_id, mayhem_id, "session obnovena");
            }
            None => {
                sessions.insert(
                    user_id.to_owned(),
                    Session {
                        session_id: format!("session_{}", uuid::Uuid::new_v4()),
                        user_id: user_id.to_owned(),
                        mayhem_id: mayhem_id.to_owned(),
                        hostname: hostname.to_owned(),
                        username,
                        visiting_friend_id: None,
                        connected_at: now,
                        last_active: now,
                    },
                );
                tracing::info!(
                    user_id,
                    mayhem_id,
                    hostname,
                    total_active = sessions.len(),
                    "session vytvořena"
                );
            }
        }
        true
    }

    /// Vrátí session, pokud existuje a není prošlá; prošlou odstraní.
    pub fn get_session(&self, user_id: &str) -> Option<Session> {
        self.get_session_at(user_id, Instant::now())
    }

    fn get_session_at(&self, user_id: &str, now: Instant) -> Option<Session> {
        let mut sessions = self.sessions.write().expect("session zámek je otrávený");
        match sessions.get(user_id) {
            Some(session) if !self.is_stale(session, now) => Some(session.clone()),
            Some(_) => {
                sessions.remove(user_id);
                None
            }
            None => None,
        }
    }

    /// Všechny aktivní sessions, nejnovější první; prošlé odstraní.
    pub fn active_sessions(&self) -> Vec<Session> {
        self.active_sessions_at(Instant::now())
    }

    fn active_sessions_at(&self, now: Instant) -> Vec<Session> {
        let mut sessions = self.sessions.write().expect("session zámek je otrávený");
        sessions.retain(|_, s| !self.is_stale(s, now));
        let mut active: Vec<Session> = sessions.values().cloned().collect();
        active.sort_by_key(|s| std::cmp::Reverse(s.connected_at));
        active
    }

    pub fn active_player_count(&self) -> usize {
        self.active_sessions().len()
    }

    pub fn update_activity(&self, user_id: &str) -> bool {
        let mut sessions = self.sessions.write().expect("session zámek je otrávený");
        match sessions.get_mut(user_id) {
            Some(session) => {
                session.last_active = Instant::now();
                true
            }
            None => false,
        }
    }

    pub fn set_visiting_friend(&self, user_id: &str, friend_mayhem_id: &str) -> bool {
        let mut sessions = self.sessions.write().expect("session zámek je otrávený");
        match sessions.get_mut(user_id) {
            Some(session) => {
                session.visiting_friend_id = Some(friend_mayhem_id.to_owned());
                session.last_active = Instant::now();
                true
            }
            None => false,
        }
    }

    pub fn visiting_friend(&self, user_id: &str) -> Option<String> {
        self.get_session(user_id).and_then(|s| s.visiting_friend_id)
    }

    pub fn clear_visiting_friend(&self, user_id: &str) -> bool {
        let mut sessions = self.sessions.write().expect("session zámek je otrávený");
        match sessions.get_mut(user_id) {
            Some(session) => {
                session.visiting_friend_id = None;
                true
            }
            None => false,
        }
    }

    pub fn end_session(&self, user_id: &str) -> bool {
        self.sessions
            .write()
            .expect("session zámek je otrávený")
            .remove(user_id)
            .is_some()
    }

    pub fn clear_all(&self) {
        self.sessions
            .write()
            .expect("session zámek je otrávený")
            .clear();
    }

    /// Odstraní prošlé sessions, vrací počet odstraněných.
    pub fn cleanup_expired(&self) -> usize {
        self.cleanup_expired_at(Instant::now())
    }

    fn cleanup_expired_at(&self, now: Instant) -> usize {
        let mut sessions = self.sessions.write().expect("session zámek je otrávený");
        let before = sessions.len();
        sessions.retain(|_, s| !self.is_stale(s, now));
        before - sessions.len()
    }

    pub fn statistics(&self) -> SessionStatistics {
        let now = Instant::now();
        let sessions = self.active_sessions_at(now);
        let lengths: Vec<u64> = sessions.iter().map(|s| s.seconds_active(now)).collect();
        let mut server_distribution: HashMap<String, usize> = HashMap::new();
        for session in &sessions {
            *server_distribution
                .entry(session.hostname.clone())
                .or_default() += 1;
        }
        SessionStatistics {
            total_active: sessions.len(),
            average_session_length_secs: if lengths.is_empty() {
                0
            } else {
                lengths.iter().sum::<u64>() / lengths.len() as u64
            },
            longest_session_secs: lengths.iter().max().copied().unwrap_or(0),
            shortest_session_secs: lengths.iter().min().copied().unwrap_or(0),
            server_distribution,
        }
    }

    fn is_stale(&self, session: &Session, now: Instant) -> bool {
        now.saturating_duration_since(session.last_active) > self.timeout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_get_and_end_session() {
        let manager = SessionManager::default();
        assert!(!manager.track_session("", "mid", "host", None));
        assert!(manager.track_session("1", "mid1", "host", Some("homer".to_owned())));
        assert_eq!(manager.active_player_count(), 1);

        let session = manager.get_session("1").unwrap();
        assert_eq!(session.mayhem_id, "mid1");
        assert!(session.session_id.starts_with("session_"));

        // Obnova zachová session_id i čas připojení.
        assert!(manager.track_session("1", "mid1", "host", None));
        let renewed = manager.get_session("1").unwrap();
        assert_eq!(renewed.session_id, session.session_id);
        assert_eq!(renewed.connected_at, session.connected_at);
        assert_eq!(renewed.username.as_deref(), Some("homer"));

        assert!(manager.end_session("1"));
        assert!(!manager.end_session("1"));
        assert_eq!(manager.active_player_count(), 0);
    }

    #[test]
    fn expired_sessions_are_removed() {
        let manager = SessionManager::new(Duration::from_secs(300));
        let start = Instant::now();
        manager.track_session_at("1", "mid1", "host", None, start);
        manager.track_session_at("2", "mid2", "host", None, start + Duration::from_secs(290));

        let later = start + Duration::from_secs(301);
        assert!(manager.get_session_at("1", later).is_none());
        assert_eq!(manager.cleanup_expired_at(later), 0); // "1" už odstraněna výše
        assert_eq!(manager.active_sessions_at(later).len(), 1);
    }

    #[test]
    fn visiting_friend_and_statistics() {
        let manager = SessionManager::default();
        manager.track_session("1", "mid1", "host-a", None);
        manager.track_session("2", "mid2", "host-a", None);
        assert!(manager.set_visiting_friend("1", "mid2"));
        assert_eq!(manager.visiting_friend("1").as_deref(), Some("mid2"));
        assert!(manager.clear_visiting_friend("1"));
        assert_eq!(manager.visiting_friend("1"), None);

        let stats = manager.statistics();
        assert_eq!(stats.total_active, 2);
        assert_eq!(stats.server_distribution.get("host-a"), Some(&2));
    }
}
