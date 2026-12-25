//! Project Eden – soukromý TSTO server v Rustu.
//!
//! Původně GameServer-Reborn-Rust, vlastní verze projektu
//! [StormFusions/GameServer-Reborn](https://github.com/StormFusions/GameServer-Reborn)
//! (GPL-3.0) bez Node.js.
//!
//! Fáze 1 · Jádro: vstupní bod serveru, konfigurace, databáze uživatelů,
//! protobuf zprávy, logování a sessions.
//! Fáze 2 · Herní API: land, přátelé, pozvánky, měna, eventy, admin,
//! gameplay config, uživatelé, director/user platform, telemetrie.
//! Fáze 3 · Auth a proxy: connect/token, probe, identity proxy,
//! návštěvy přátel.
//! Fáze 4 · Dashboardy: admin dashboard, user dashboard a
//! dashboard API (askama šablony).
//! Fáze 5 · Provoz: zálohy, cache souborů/DLC, e-maily,
//! metriky a logování do `latest.log`.

#![forbid(unsafe_code)]

pub mod admin_auth;
pub mod app;
pub mod avatar;
pub mod backup;
pub mod backup_remote;
pub mod config;
pub mod currency_store;
pub mod db;
pub mod discord_presence;
pub mod email;
pub mod event_schedule;
pub mod file_cache;
pub mod firewall;
pub mod friend_visits;
pub mod integrity;
pub mod logging;
pub mod metrics;
pub mod proto;
pub mod rate_limit;
pub mod rewards;
pub mod routes;
pub mod session;
pub mod stats;
pub mod tls;
pub mod town_cache;
pub mod tsto;
pub mod updater;
