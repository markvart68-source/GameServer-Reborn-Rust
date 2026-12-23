//! GameServer-Reborn v Rustu – vlastní verze projektu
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

pub mod app;
pub mod config;
pub mod db;
pub mod friend_visits;
pub mod proto;
pub mod routes;
pub mod session;
