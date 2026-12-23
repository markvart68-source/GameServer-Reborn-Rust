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
| 4 · Dashboardy | admin dashboard, user dashboard a dashboard API (askama šablony, zabezpečené admin přihlášení) | ✅ hotovo |
| 5 · Provoz | zálohy, DLC, e-maily, metriky | ⏳ |

## Spuštění

Potřebuješ Rust toolchain (stable, edition 2024):

```sh
cargo run --release
```

Při prvním startu se vytvoří `config.toml` s vygenerovaným `admin_key`
a databáze `data/users.db` (schéma kompatibilní s originálem, takže jde
použít i existující databázi). Ukázka konfigurace je v `config.example.toml`;
vybrané hodnoty lze přepsat proměnnými prostředí `GSR_*` (port i přes
`LISTEN_PORT` jako v originálu). Cestu ke konfiguraci lze předat jako argument:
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
- Admin dashboard na `/dashboard` (general, event, users, players,
  savefiles, backups, config, logs) a jeho JSON API pod
  `/dashboard/api/...`; přihlášení klíčem `admin_key` z konfigurace
- User dashboard na `/userdash` (registrace a přihlášení e-mailem
  s ověřovacím kódem, změna jména/e-mailu, import/export města,
  správa přátel, smazání účtu) a API pod `/userdash/api/...`
  (sdílené dashboard API je jako v originálu mountované pod oběma
  prefixy)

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
- Admin routy (`/mh/games/admin/resetTimers/...` a
  `admin/inspectLand/...`) už nejsou veřejné jako v originálu:
  vyžadují admin session z dashboardu, hlavičku `x-admin-key`,
  případně kompatibilní cookie `adminKey` se správným klíčem.
- Vědomé opravy bugů originálu: currency používá `starting_donuts`
  i v GET (originál četl neexistující `initialDonutAmount`),
  extraLandUpdate pracuje s právě odvozenou cestou k měně (originál
  spadl na prázdné `CurrencySavePath`), adresáře hráčů se vytváří
  rekurzivně a DELETE přítele maže obousměrně bez SQL precedenčního
  bugu. Druhá (nedosažitelná) GET event routa originálu není portovaná.
- `inspectLand` převádí LandMessage na JSON přes prost-reflect;
  nenastavená optional skalární pole se na rozdíl od protobufjs
  `defaults: true` vynechávají.


## Dashboardy a zabezpečení (Fáze 4)

- Šablony jsou vlastní, čisté askama 0.16 šablony v `templates/`
  (ne pixelová kopie Pug originálu); původní CSS, `events.json`
  a obrázek user dashboardu jsou převzaté pod GPL-3.0 v `assets/`
  a vložené do binárky. Cesty `/dashboard`, `/userdash` a tvary
  většiny JSON odpovědí zůstávají kompatibilní s originálem.
- Admin login porovnává `admin_key` v konstantním čase. Cookie
  `adminSession` obsahuje jen náhodný server-side session token
  (platnost 48 h), ne samotný klíč jako v originálu; je HttpOnly
  a SameSite=Strict. Pro API klienty zůstává kompatibilita přes
  hlavičku `x-admin-key` a původní cookie `adminKey`. Prázdný
  `admin_key` nepustí nikoho. Logout session na serveru ruší.
- User dashboard používá cookie `userToken` s `UserAccessToken`
  hráče (HttpOnly, SameSite=Strict) jako originál. Ověřovací kód
  se při loginu kontroluje, když je zapnuté SMTP **nebo** TSTO API
  (originál při samotném TSTO kód nekontroloval); odeslání kódu
  znovu používá funkce z identity proxy Fáze 3. Když není zapnuté
  ani jedno, kód se neposílá ani nekontroluje jako v originálu –
  pro veřejný provoz proto SMTP nebo TSTO API zapni. Širší
  e-mailová funkcionalita zůstává ve Fázi 5.
- Cookies nemají příznak `Secure`, aby dashboard fungoval i lokálně
  přes HTTP. Při veřejném provozu server postav za HTTPS
  (reverse proxy) a `admin_key` drž v tajnosti; CORS zůstává
  permisivní kvůli hernímu klientovi jako v originálu.
- Konfigurace v dashboardu používá snake_case klíče TOML
  konfigurace (originál měl camelCase JSON). `GET
  /dashboard/api/config/get` nikdy nevrací tajemství (`admin_key`,
  `jwt_secret`, `tsto_api_key`, `smtp_pass` jsou prázdné) a update
  prázdnou hodnotu tajemství chápe jako „ponechat“. Mění se jen
  známé klíče v config souboru; běžící proces se nepřenačítá,
  změny platí po restartu (tlačítko restartu spouští stejnou
  binárku se stejnými argumenty jako originál).
- Zálohy patří do Fáze 5: dashboard umí vypsat existující zálohy
  z metadat v `backup_directory`, ale create/delete/restore vrací
  `501` s jasnou hláškou o Fázi 5. Logy čtou/streamují/mažou
  soubor `latest.log` v pracovním adresáři jako originál, ale
  tracing do něj zatím nezapisuje – zápis a rotace logu jsou
  provozní část Fáze 5.
- Další vědomé odchylky: `friends/debug/all-users` vyžaduje admina
  (originál přijímal jakýkoli neověřený token), mazání měst/účtů
  validuje MayhemId proti path traversal, smazání uživatele maže
  i řádky přátelství v obou směrech, `event/set` vrací odpověď
  jen jednou (originál měl double-response bug) a
  `general/statistics.connectedUsers` počítá aktivní herní
  sessions. `players/count` zůstává veřejný jako v originálu,
  vrací ale jen počet aktivních hráčů.
