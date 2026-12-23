# GameServer-Reborn-Rust

Vlastní verze projektu [StormFusions/GameServer-Reborn](https://github.com/StormFusions/GameServer-Reborn)
(soukromý server pro The Simpsons™: Tapped Out) přepsaná do **Rustu bez Node.js**.
Původní projekt i tato verze jsou pod licencí **GPL-3.0** (viz `LICENSE`).

## Stav přepisu

| Fáze | Obsah | Stav |
| --- | --- | --- |
| 1 · Jádro | vstupní bod (tokio+axum), konfigurace (config.toml), databáze uživatelů (SQLite WAL), protobuf zprávy (prost), logování (tracing), sessions | ✅ hotovo |
| 2 · Herní API | land, přátelé, pozvánky, měna, eventy, admin akce, gameplay/client config, uživatelé a statistiky, director/user platform, telemetrie a tracking | ✅ hotovo |
| 3 · Auth a proxy | connect/token, probe, identity proxy, návštěvy přátel | ✅ hotovo |
| 4 · Dashboardy | admin + user dashboard | ⏳ |
| 5 · Provoz | zálohy, DLC, e-maily, metriky | ⏳ |

## Spuštění

Potřebuješ Rust toolchain (stable, edition 2024):

```sh
cargo run --release
```

Při prvním startu se vytvoří `config.toml` s vygenerovaným `admin_key`
a databáze `data/users.db` (schéma kompatibilní s originálem, takže jde
použít i existující databázi). Ukázka konfigurace je v `config.example.toml`;
hodnoty lze přepsat proměnnými prostředí `GSR_*` (port i přes `LISTEN_PORT`
jako v originálu). Cestu ke konfiguraci lze předat jako argument:
`cargo run --release -- moje-config.toml`.

Server standardně naslouchá na portu 4242:

- `GET /` → `Hello, World!` (jako originál)
- `GET /health` → JSON se stavem serveru, databáze a počtem aktivních sessions
- Herní API pod `/mh/games/...` (protoland, protocurrency,
  extraLandUpdate, friendData, event, lobby/time, protoClientConfig,
  admin/resetTimers, admin/inspectLand), `/mh/gameplayconfig`,
  `/mh/users`, `/mh/userstats`, `/mh/clienttelemetry`
- Přátelé a pozvánky pod `/friends/...` i `/2/users/...`
  (a také pod `/mh/games/...`, jako v originálu)
- `/director/api/{platform}/getDirectionByPackage|getDirectionByBundle`,
  `/user/api/{platform}/getDeviceID|validateDeviceID|getAnonUid`,
  `/tracking/api/core/logEvent`
- Auth: `GET /probe` (prázdná odpověď), `GET /connect/auth`
  (anonymní/e-mail/EA účet), `POST /connect/token`,
  `GET /connect/tokeninfo`
- Identity proxy pod `/proxy/identity/`: `pids/{id}/personas`,
  `pids/me/personas/{id}`, `personas?displayName=…`,
  `geoagerequirements`, `progreg/code`, `links`,
  `invitations/inbound|outbound`, `invitations`,
  `friends/inviteFriend|confirmInvitation|deleteFriend`

Herní JSON konfigurace se čtou z `configs/` a directions z
`directions/` (cesty lze změnit v config.toml klíči
`configs_directory` / `directions_directory`).

Logování řídí `RUST_LOG` (např. `RUST_LOG=info`), JSON výstup zapne
`GSR_LOG_FORMAT=json`.

## Vývoj

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Protobuf typy se generují při buildu z `proto/TappedOut.proto` pomocí
prost-build a vendored protoc, takže není potřeba nic instalovat navíc.

## Poznámky ke kompatibilitě

- Schéma SQLite (`UserData`, `Friends`, indexy) je totožné s originálem.
- `TappedOut.proto` používá proto2 sémantiku (enumy nezačínají nulou,
  vlastní default hodnoty), kterou protobufjs toleroval; pro protoc je
  soubor označen jako proto2 a polím bez labelu doplněno `optional`.
  Wire formát se nemění.
- Konfigurační klíče odpovídají `config.json` originálu, jen v snake_case
  a v TOML místo JSON.
- Chybové XML, protobuf payloady i překlep „AcessToken“ v currency
  a GET protoland jsou zachované 1:1 podle originálu.
- Access token/code nejsou JWT, ale
  `base64url(prefix + 16 náhodných bajtů + userId)` jako v originálu;
  JWT (HS256) je jen `id_token` z `/connect/token`, claims 1:1
  včetně expirace 368435455 s. Podpisový klíč je v konfiguraci
  (`jwt_secret` / `GSR_JWT_SECRET`); výchozí hodnota je veřejný klíč
  z originálu, který herní klient očekává – jeho změna může rozbít
  přihlášení klienta. Herní routy ověřují `UserAccessToken`
  z hlaviček `nucleus_token` / `mh_auth_params` proti DB jako
  originál (JWT se na nich nekontroluje).
- Ověřovací kód z `progreg/code` se odesílá přes TSTO API
  (`use_tsto_api`, reqwest) nebo SMTP (`use_smtp`, lettre);
  bez obojího endpoint jen validuje jako originál. Cred se při
  EA loginu porovnává textově (originál striktně číslo vs řetězec,
  takže kód ze SMTP nikdy neseděl).
- Geo/age hodnoty identity proxy jsou v konfiguraci
  (`geo_country`, `geo_min_age_with_consent`,
  `geo_min_legal_contact_age`, `geo_min_legal_reg_age`),
  výchozí jako hardcoded originál.
- Návštěvy přátel: originál měl `friendVisitTracking.js` jako mrtvý
  kód (tabulky ani nevytvářel). Tady tabulky `FriendVisits`/
  `FriendActions` existují a tracking je napojený na GET protoland
  přítele a POST event; souhrn akcí plní `allFriendActionsCount`.
- Chybějící `response_type`, neznámý `grant_type` a chybějící
  Authorization hlavička vrací 400 (originál spadl/neodpověděl).
- Admin routy (`/mh/games/admin/...`) jsou jako v originálu bez
  autentizace – nevystavuj server do veřejného internetu, dokud
  nebude Fáze 4.
- Vědomé opravy bugů originálu: currency používá `starting_donuts`
  i v GET (originál četl neexistující `initialDonutAmount`),
  extraLandUpdate pracuje s právě odvozenou cestou k měně (originál
  spadl na prázdné `CurrencySavePath`), adresáře hráčů se vytváří
  rekurzivně a DELETE přítele maže obousměrně bez SQL precedenčního
  bugu. Druhá (nedosažitelná) GET event routa originálu není portovaná.
- `inspectLand` převádí LandMessage na JSON přes prost-reflect;
  nenastavená optional skalární pole se na rozdíl od protobufjs
  `defaults: true` vynechávají.
