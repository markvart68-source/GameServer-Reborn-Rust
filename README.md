# Project Eden

**Čeština** | [English](README.en.md)

Soukromý server pro The Simpsons™: Tapped Out v Rustu. Projekt se původně
jmenoval **GameServer-Reborn-Rust** a je vlastní verzí projektu [StormFusions/GameServer-Reborn](https://github.com/StormFusions/GameServer-Reborn)
(soukromý server pro The Simpsons™: Tapped Out) přepsaná do **Rustu bez Node.js**.
Původní projekt i tato verze jsou pod licencí **GPL-3.0** (viz `LICENSE`).

## Alpha release v0.1.0-alpha.15

Aktuální alpha verze (25. 12. 2026) je zkompilovaná a zabalená pro Windows
i Ubuntu, bez nutnosti instalovat Rust:

- `Project-Eden-v0.1.0-alpha.15-windows-x64.zip` – rozbal a dvojklik
  na `Project-Eden.exe` (spouštěč s ikonou čokoládového donutu;
  samotný server je `project-eden-server.exe`),
  dashboard se otevře v prohlížeči.
- `Project-Eden-v0.1.0-alpha.15-ubuntu-x64.tar.gz` – rozbal a spusť
  `./start-ubuntu.sh`.
- `SHA256SUMS.txt` – kontrolní součty balíčků.
- `sbom-server.cdx.json` a `sbom-launcher.cdx.json` – SBOM
  (CycloneDX seznam závislostí); balíčky i SBOM mají GitHub
  atestaci původu.

Balíčky najdeš v sekci **Releases** tohoto repozitáře:
[v0.1.0-alpha.15](https://github.com/markvart68-source/Project-Eden/releases/tag/v0.1.0-alpha.15). Co alpha obsahuje
a známá omezení popisuje [CHANGELOG.md](CHANGELOG.md). Pozor: zatím bez
end-to-end testu s herním klientem a odesílání ověřovacích kódů přes
SMTP/TSTO není ověřené živě.

## Ukázky

Admin dashboard – přehled serveru, průvodce prvním spuštěním a aktualizace:

![Admin dashboard](docs/screenshots/admin-dashboard.png)

Živá konzole – logy serveru v reálném čase přímo v dashboardu:

![Živá konzole](docs/screenshots/admin-console.png)

Správa hráčů s avatary:

![Hráči](docs/screenshots/admin-players.png)

User dashboard pro hráče – účet a avatar, import/export města, žebříček a přátelé:

![User dashboard](docs/screenshots/user-dashboard.png)

## Stav přepisu

| Fáze | Obsah | Stav |
| --- | --- | --- |
| 1 · Jádro | vstupní bod (tokio+axum), konfigurace (config.toml), databáze uživatelů (SQLite WAL), protobuf zprávy (prost), logování (tracing), sessions | ✅ hotovo |
| 2 · Herní API | land, přátelé, pozvánky, měna, eventy, admin akce, gameplay/client config, uživatelé a statistiky, director/user platform, telemetrie a tracking | ✅ hotovo |
| 3 · Auth a proxy | connect/token, probe, identity proxy, návštěvy přátel | ✅ hotovo |
| 4 · Dashboardy | admin dashboard, user dashboard a dashboard API (askama šablony, zabezpečené admin přihlášení) | ✅ hotovo |
| 5 · Provoz | zálohy, cache souborů/DLC, e-maily, metriky, logování do latest.log | ✅ hotovo |

## Spuštění

### Windows

Dvojklik na **`Project-Eden.exe`** (spouštěč s ikonou čokoládového
donutu, zdrojáky v `launcher/`; donut ikonu má i samotný
`project-eden-server.exe`) nebo na **`start-windows.bat`**. Při prvním
spuštění server sestaví (vyžaduje Rust toolchain z
[rustup.rs](https://rustup.rs) a Visual Studio Build Tools), pak ho rovnou
spustí a jakmile odpovídá, otevře dashboard
http://localhost:4242/dashboard v prohlížeči (port bere z
`config.toml`, takže funguje i vlastní `listen_port`).

**Windows Firewall se nastaví sám:** při spuštění se zkontroluje
příchozí TCP pravidlo „Project Eden (4242)“ a když chybí, přidá se –
bez práv správce vyskočí jeden UAC dotaz. Když ho odmítneš, server
běží dál, jen port případně povol ručně. Když pravidlo existuje,
na nic se to neptá. Vypnout jde volbou `windows_firewall = false`
v `config.toml` (nebo `GSR_NO_FIREWALL=1`). Platí i při přímém
spuštění `project-eden-server.exe`; jako služba se to přeskočí.
Spouštěč sám sestavíš příkazem
`cargo build --release --manifest-path launcher/Cargo.toml`
(výsledek `launcher/target/release/Project-Eden.exe` zkopíruj do kořene projektu).

### Ubuntu / Linux

```sh
chmod +x setup-ubuntu.sh start-ubuntu.sh
./setup-ubuntu.sh   # jednorázově: závislosti + Rust + release build
./start-ubuntu.sh   # spuštění serveru
```

Pro běh na pozadí jako systemd služba (start po rebootu) je připravený
`deploy/project-eden.service` – návod k instalaci je v hlavičce souboru.

### Ručně

Potřebuješ Rust toolchain (stable, edition 2024):

```sh
cargo build --release
./target/release/project-eden-server
# nebo vývojově: cargo run --release
```

Při prvním startu se vytvoří `config.toml` s vygenerovaným `admin_key`
(pro API hlavičku `x-admin-key`) a databáze `data/users.db` (schéma
kompatibilní s originálem, takže jde použít i existující databázi).
Admin účet pro dashboard si při prvním otevření `/dashboard`
vytvoříš v setup formuláři (e-mail + heslo, viz níže). Ukázka konfigurace je v `config.example.toml`;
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
- DLC soubory pod `/dlc/...` (adresář `dlc_directory`), chybějící
  se při nastavené `dlc_upstream_url` stáhnou jen z ní do cache
- `GET /metrics` → Prometheus metriky (standardně jen pro
  přihlášený účet dashboardu / admina,
  hlavička `x-admin-key`; `metrics_require_admin = false` vrací
  veřejné chování originálu)
- Admin dashboard na `/dashboard` (přehled, event, uživatelé,
  hráči, uložená města, zálohy, konfigurace, logy, živá konzole,
  zabezpečení, audit log, hromadné akce, přihlášení, statistiky)
  a jeho JSON
  API pod `/dashboard/api/...`; přihlášení e-mailem a heslem,
  volitelně s dvoufázovým ověřením (TOTP). Dashboard umí
  češtinu (výchozí) i angličtinu a světlý/tmavý režim
  (výchozí automaticky podle systému) – přepínače jsou
  v postranním menu
- User dashboard na `/userdash` (registrace a přihlášení e-mailem
  s ověřovacím kódem, změna jména/e-mailu, vlastní avatar,
  import/export města, žebříček, správa přátel, smazání účtu)
  v kartách ve stylu
  admin dashboardu, česky/anglicky a světlý/tmavý režim přes
  stejné přepínače (cookies `dash_lang` / `dash_theme`), a API
  pod `/userdash/api/...` (sdílené dashboard API je jako
  v originálu mountované pod oběma prefixy)

Herní JSON konfigurace se čtou z `configs/` a directions z
`directions/` (cesty lze změnit v config.toml klíči
`configs_directory` / `directions_directory`).

Logování řídí `RUST_LOG` (např. `RUST_LOG=info`), JSON výstup zapne
`GSR_LOG_FORMAT=json`. Současně se loguje do `latest.log`
v pracovním adresáři (dashboard z něj čte logy) s rotací po
10 MiB na `latest.log.1` … `.5`; cestu a limity mění
`GSR_LOG_FILE` (prázdná = vypnuto), `GSR_LOG_MAX_BYTES`
a `GSR_LOG_KEEP`. Při startu se předchozí `latest.log` přesune
na `.1` (originál ho mazal).

**Živá konzole** v admin dashboardu (`/dashboard/console`,
přihlášený účet libovolné role) ukazuje tentýž výstup
v reálném čase přes SSE (`GET /dashboard/api/console/stream`):
při připojení posledních 500 řádků z ring bufferu v paměti,
pak nové řádky hned, jak vzniknou. Řádky jsou barevné podle
kategorie (legenda je přímo nad konzolí): zelená = běžné
zprávy, které lze ignorovat, žlutá = varování, modrá =
přátelé (žádosti, friendData, návštěvy), červená = chyby
a selhání, bílá = ostatní (debug/trace; ve světlém režimu
tmavý ekvivalent). Stejné barvy má i terminálový výstup
serveru (ANSI jen na TTY, `NO_COLOR` je vypne; `latest.log`
a JSON výstup zůstávají bez barev). Umí filtr podle úrovně
(chyby / varování a chyby / info a výše / jen přátelé),
hledání v textu,
pauzu, automatické posouvání a vymazání zobrazení (jen
v prohlížeči, log soubor se nemění). Příkazový vstup nemá –
akce serveru jsou tlačítka v dashboardu. Pomalý klient
o řádky přijde (konzole mu to ohlásí), logování ani server
na nikoho nečekají.

## Donuty (donuts.txt)

Zůstatek donutů každého hráče je v čitelném souboru
`data/<mayhemId>/donuts.txt`, takže jde jednoduše upravit
v textovém editoru i za běhu serveru:

```ini
# Donuty hráče – uprav číslo a ulož, server si ho načte
# při dalším požadavku hry. Neměň názvy klíčů.
balance=1234
total_purchased=0
total_awarded=1234
created_at=1715911362
updated_at=1798068000000
```

Stačí změnit `balance` (případně i `total_awarded`) a uložit –
server soubor načítá při každém požadavku hry i dashboardu, restart
není potřeba. Vedle něj se dál udržuje synchronizovaný protobuf
`<mayhemId>.currency` jako v originálu (kompatibilita/záloha);
herní protokol se nemění. Existujícím hráčům se `donuts.txt`
vytvoří automaticky z jejich `.currency` souboru při prvním
požadavku. Když je `donuts.txt` neplatný (např. nečíselný
`balance`), server zaloguje warning, použije hodnotu z `.currency`
a soubor nepřepíše – po opravě čísla se zase začne používat.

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
  (`use_tsto_api`, reqwest, `POST https://tsto.app/api/auth/sendCode`
  dle dokumentace tsto.app; kód z odpovědi se ukládá a ověřuje
  lokálně) nebo SMTP (`use_smtp`, lettre); bez obojího endpoint
  jen validuje jako originál. Platnost TSTO klíče jde ověřit
  tlačítkem „Ověřit TSTO klíč“ v dashboardu (handshake) a při
  smazání účtu se posílá wipeNotice e-mail
  (`tsto_wipe_notice_enabled`). Cred se při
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
  vyžadují session z dashboardu (admin i moderátor – reset
  timerů je bezpečná akce), nebo hlavičku `x-admin-key`.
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
- Přihlášení do admin dashboardu je e-mailem a heslem. Při prvním
  spuštění bez účtu dashboard nabídne setup formulář
  (e-mail, heslo aspoň 10 znaků); setup endpoint funguje, jen
  dokud žádný účet neexistuje, a vytvoří prvního admina. Heslo
  se ukládá jen jako argon2id hash v tabulce `AdminAccount`
  v `users.db`. V sekci **Zabezpečení** (`/dashboard/security`)
  jde vlastní heslo změnit a zapnout dvoufázové ověření (2FA):
  TOTP kód z autentizační aplikace (QR kód i ruční zadání
  secretu) a 8 jednorázových záložních kódů, které se zobrazí
  jen jednou (v DB jsou jen jejich SHA-256 hashe). Heslo i 2FA
  má každý účet vlastní. Přihlášení s 2FA má druhý krok pro
  6místný kód, nebo záložní kód. Neúspěšná přihlášení omezuje
  rate limiter: po 5 neúspěších se IP i e-mail zamknou na
  15 minut. Cookie `adminSession` obsahuje jen náhodný
  server-side session token (platnost 48 h), je HttpOnly a
  SameSite=Strict; logout session na serveru ruší.
- **Více účtů s rolemi**: účtů dashboardu může být víc, každý
  s rolí `admin` (smí vše) nebo `moderator` (jen čtení
  a bezpečné akce: ban/odbanování a whitelist hráčů, nastavení
  donutů, reset timerů, event a plánování eventů, vytvoření
  zálohy, vlastní heslo a 2FA). Moderátor nesmí konfiguraci
  (ani číst), obnovu ani mazání záloh, mazání hráčů/měst/logů,
  úpravu identity hráče, import města, hromadné akce,
  start/stop/restart serveru, aktualizace ani správu účtů –
  vynuceno na serveru (API i stránky vrací `403`, menu položky
  se moderátorovi navíc skryjí). Stávající účet z doby před
  rolemi se při migraci databáze stane prvním adminem (heslo
  i 2FA fungují dál). Další účty přidává admin v sekci
  **Zabezpečení → Účty dashboardu** pozvánkou: server vytvoří
  jednorázový odkaz `/dashboard/invite?token=…` (platnost
  7 dní, v DB je jen SHA-256 hash tokenu, odkaz se ukáže jen
  jednou), který admin pozvanému předá bezpečnou cestou;
  pozvaný si na odkazu nastaví vlastní heslo (admin ho nikdy
  nevidí) a je rovnou přihlášený. Čekající pozvánku jde
  obnovit novým odkazem; aktivnímu účtu pozvánka heslo
  nepřepíše. Admin tamtéž mění role a odebírá účty – vlastní
  roli/účet si změnit nemůže a posledního admina nelze
  degradovat ani smazat. Role se při každém požadavku čte
  z databáze, takže povýšení/degradace/odebrání platí okamžitě
  i pro existující session. API: `GET
  /dashboard/api/security/accounts`, `POST
  .../accounts/invite|role|delete` (jen admin), `POST
  /dashboard/invite/accept` (přijetí pozvánky).
- `admin_key` z konfigurace už neslouží k přihlášení v prohlížeči,
  zůstává jen pro API klienty přes hlavičku `x-admin-key`
  (skripty, metriky), porovnává se v konstantním čase a má práva
  plného admina (v auditu jako actor `x-admin-key`, role
  `admin`; nastavení zabezpečení přes klíč míří na první admin
  účet). Původní cookie `adminKey` už nefunguje. Nouzový reset
  (zapomenuté heslo i 2FA): v `config.toml` nastav
  `admin_reset = true` a restartuj server – při startu se smažou
  **všechny** účty dashboardu (admini i moderátoři) a dashboard
  znovu nabídne setup prvního admina. Po vytvoření nového účtu
  `admin_reset` zase vypni, jinak se účty smažou při každém
  startu.
- User dashboard používá cookie `userToken` s `UserAccessToken`
  hráče (HttpOnly, SameSite=Strict) jako originál. Ověřovací kód
  se při loginu kontroluje, když je zapnuté SMTP **nebo** TSTO API
  (originál při samotném TSTO kód nekontroloval); odeslání kódu
  znovu používá funkce z identity proxy Fáze 3. Když není zapnuté
  ani jedno, kód se neposílá ani nekontroluje jako v originálu –
  pro veřejný provoz proto SMTP nebo TSTO API zapni.
- Dashboardy posílají bezpečnostní hlavičky: CSP (jen vlastní
  zdroje, žádný cizí rám – clickjacking; inline skripty šablon
  jsou povolené), `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`
  a střídmou `Permissions-Policy`. Herní API je nemá, aby se
  nerozbil klient. Hesla, kódy a TOTP secret se v paměti drží
  jako `Zeroizing` a po použití přepíšou; kód serveru
  i launcheru zakazuje `unsafe` (`#![forbid(unsafe_code)]`).
- Cookies mají příznak `Secure` jen při zapnutém HTTPS
  (`https_enabled`, viz sekce Volitelné HTTPS níže), aby
  dashboard fungoval i lokálně přes HTTP. Při veřejném provozu
  HTTPS zapni (nebo server postav za HTTPS reverse proxy)
  a `admin_key` drž v tajnosti; CORS zůstává permisivní kvůli
  hernímu klientovi jako v originálu.
- Konfigurace v dashboardu používá snake_case klíče TOML
  konfigurace (originál měl camelCase JSON). `GET
  /dashboard/api/config/get` nikdy nevrací tajemství (`admin_key`,
  `jwt_secret`, `tsto_api_key`, `smtp_pass`,
  `backup_remote_password` jsou prázdné) a update
  prázdnou hodnotu tajemství chápe jako „ponechat“. Mění se jen
  známé klíče v config souboru; běžící proces se nepřenačítá,
  změny platí po restartu (tlačítko restartu spouští stejnou
  binárku se stejnými argumenty jako originál).
- Jazyk a vzhled admin dashboardu: přepínač v postranním menu
  (na login/setup stránce nahoře) volí češtinu (výchozí), nebo
  angličtinu (cookie `dash_lang`) a vzhled automaticky podle
  systému (`prefers-color-scheme`, výchozí), světlý, nebo tmavý
  (cookie `dash_theme`; CSS proměnné v `assets/dashboard.css`).
  Přeložené jsou menu, nadpisy, tlačítka, hlavní popisky a úvodní
  texty všech admin stránek včetně login/setup, průvodce prvním
  spuštěním a hlavní dynamická tlačítka v tabulkách. Nepřeložené
  zůstávají odpovědi a chybové zprávy API (tvar kompatibilní
  s originálem), názvy konfiguračních klíčů, obsah logů a audit
  logu a některé potvrzovací hlášky v JS. Stejný jazyk a vzhled
  (včetně přepínačů v horní liště) má i user dashboard.
- Import města z originálu jedním kliknutím: v admin dashboardu
  v sekci **Uložená města** u vybraného hráče tlačítko
  *Importovat město* (v user dashboardu totéž pro vlastní
  město) – vybere se soubor `.land` exportovaný z původního
  serveru (tam tlačítko Export town, případně soubor
  `data/<mayhemId>/<mayhemId>.land`). Soubor se před uložením
  ověří jako platný protobuf `LandMessage` (max. 50 MiB);
  neplatný soubor se odmítne (`400 Invalid town file`) a původní
  město zůstane beze změny. Před přepsáním se původní město
  zálohuje vedle něj jako `<soubor>.bak-<unix čas>` a zápis je
  atomický. Hráč by při importu neměl být ve hře.
- Zálohy a logy viz sekce „Provoz (Fáze 5)“ níže.
- Další vědomé odchylky: `friends/debug/all-users` vyžaduje admina
  (originál přijímal jakýkoli neověřený token), mazání měst/účtů
  validuje MayhemId proti path traversal, smazání uživatele maže
  i řádky přátelství v obou směrech, `event/set` vrací odpověď
  jen jednou (originál měl double-response bug) a
  `general/statistics.connectedUsers` počítá aktivní herní
  sessions. `players/count` zůstává veřejný jako v originálu,
  vrací ale jen počet aktivních hráčů.

### Rate limiting a audit log

- **Rate limiting** chrání proti zneužití, neomezuje běžné
  hraní (limity jdou změnit v `config.toml`, 0 = vypnuto,
  změny platí po restartu):
  - herní API: `rate_limit_game_per_minute = 600` requestů za
    minutu z jedné IP,
  - odesílání ověřovacích kódů e-mailem (`progreg/code`
    a userdash `sendCode`):
    `rate_limit_code_email_per_10_minutes = 5` na jeden e-mail
    a `rate_limit_code_ip_per_10_minutes = 20` na jednu IP
    za 10 minut.
  Při překročení server vrací `429` s hlavičkou `Retry-After`.
  Dashboard (včetně statiky), DLC stahování ani `/health`
  se neomezují. IP klienta se bere z `x-forwarded-for`
  (server za reverse proxy/tunelem), jinak ze skutečné
  adresy spojení.
- **Audit log admin akcí** v tabulce `AdminAuditLog`
  v `users.db`: kdo (e-mail účtu, `x-admin-key` pro API
  klienty, nebo `system`), s jakou rolí (`admin`/`moderator`/
  `system`; starší záznamy roli nemají), co, kdy a detail bez
  citlivých dat (nikdy hesla, kódy, secrety ani pozvánkové
  tokeny; u změn konfigurace jen názvy klíčů). Loguje se
  setup/login/logout, pozvánky, přijetí pozvánky, změny rolí
  a odebrání účtů, změna hesla a 2FA,
  změny konfigurace, start/stop/restart serveru, zálohy
  (vytvoření/smazání/obnova), kontrola a instalace
  aktualizace, uživatelské akce (úprava, mazání, donuty,
  reset timerů, upload/export/mazání savefile), hromadné
  akce (donuty, reset timerů), ban/odbanování a whitelist
  hráčů, vyčištění logů, změny eventu a plánování eventů
  (včetně automatického zapnutí/vypnutí plánem, actor `system`). Drží se posledních 10 000 záznamů.
  Zobrazení: sekce **Audit log** v dashboardu
  (`/dashboard/audit`), API `GET /dashboard/api/audit?limit=200`
  (přihlášený účet libovolné role, nebo `x-admin-key`).

### Status stránka a průvodce prvním spuštěním

- **Veřejná status stránka** na `/status` (jednoduché HTML),
  strojově čitelná varianta na `/status.json`, případně
  `/status?format=json`. Ukazuje název serveru
  (`server_name` v `config.toml`, výchozí `Project Eden`),
  online/offline stav, počet připojených hráčů, verzi serveru
  a uptime. Neobsahuje žádná citlivá data (žádné e-maily,
  klíče ani cesty) a nedotazuje se databáze, takže server
  nezatěžuje. Vypnout jde přes `status_page_enabled = false`
  (endpoint pak vrací 404 jako neznámá cesta); změny platí po
  restartu. Když je server z dashboardu zastavený (Stop),
  stránka dál odpovídá a hlásí offline.
- **Průvodce prvním spuštěním** je checklist na hlavní stránce
  admin dashboardu (General): admin účet vytvořen, SMTP/TSTO
  API nastaveno, DLC složka existuje a obsahuje soubory,
  zálohy zapnuté a poslední záloha proběhla, autoupdate
  režim a kanál. U nesplněných položek je stručný návod
  a odkaz na příslušnou sekci dashboardu; když je vše
  splněné, checklist se schová a zůstane jen potvrzení.

### Hromadné akce, ban/whitelist a přehled přihlášení

- **Hromadné akce** v sekci **Hromadné akce** admin dashboardu
  (`/dashboard/bulk`), API `POST /dashboard/api/bulk/donuts`
  a `POST /dashboard/api/bulk/reset-timers` (jen admin,
  zapisuje se do audit logu):
  - donuty: `action` = `add` / `remove` / `set`, `amount`
    (add/remove 1–1 000 000 000, set 0–1 000 000 000),
    `scope` = `all` (všem hráčům), nebo `selected`
    s `mayhemIds` (1–1000 ID). Zapisuje se přes
    `currency_store`, takže `donuts.txt` zůstává zdroj pravdy
    a `.currency` se synchronizuje. Odebrání pod nulu se
    ořízne na 0.
  - reset timerů: stejný denní friend-timer reset jako
    jednotlivé tlačítko v Savefiles, pro všechny/vybrané.
    Poškozený land se při hromadné akci nepřepisuje, nahlásí
    se jako chyba daného hráče.
  - Každá akce vyžaduje potvrzení (v UI dialog, v API
    `confirm: true`) a odpověď hlásí `targeted` / `affected`
    / `failed` plus seznam chyb per hráč – částečná chyba
    (třeba neexistující MayhemId) ostatní hráče nezastaví.
- **Ban hráčů** v sekci Users (tlačítko Ban, povinný důvod,
  max 500 znaků; API `POST /dashboard/api/users/ban`
  `{mayhemId, banned, reason}`): ban okamžitě ukončí aktivní
  session hráče a přihlášení do hry přes connect
  (`/connect/auth`, `/connect/token` i `/connect/tokeninfo`)
  vrací 403 `Account banned: <důvod>`, dokud admin ban
  nezruší (Odbanovat). Stav je v tabulce `PlayerAccess`
  v `users.db`, akce se loguje do audit logu.
- **Whitelist režim**: `whitelist_enabled = false` je výchozí
  a přihlášení funguje jako dosud. Po nastavení na `true`
  (platí po restartu) se do hry přihlásí jen hráči, které
  admin přidal na whitelist (Users → „Na whitelist“, API
  `POST /dashboard/api/users/whitelist`
  `{mayhemId, whitelisted}`); ostatním connect vrací 403
  `Account is not on the whitelist`. Příznak jde nastavit
  i předem při vypnutém režimu – doporučený postup je nejdřív
  přidat hráče a pak režim zapnout. Nový anonymní účet při
  zapnutém whitelistu vznikne, ale nepřihlásí se, dokud ho
  admin na whitelist nepřidá (najde ho v Users). Ban má
  přednost i před whitelistem.
- **Přehled přihlášení** v sekci **Přihlášení**
  (`/dashboard/logins`), API `GET /dashboard/api/logins`
  (`?limit=200`, volitelně `&mayhemId=...` filtr na hráče;
  jen admin): každé přihlášení do hry přes connect auth/token
  – kdy, kdo (MayhemId, UserId, jméno), IP pokud je známá
  (`x-forwarded-for` za proxy, jinak adresa spojení), metoda
  a výsledek (`ok` / `banned` / `not_whitelisted`; odmítnutí
  na `tokeninfo` se zapisuje taky, úspěšné `tokeninfo` ne,
  aby přehled nezaplavily opakované dotazy klienta). Bez
  tokenů a hesel, drží se posledních 10 000 záznamů
  (tabulka `PlayerLogins`).

### Plánování eventů a statistiky

- **Plánování eventů od–do** v sekci **Event** admin dashboardu
  (`/dashboard/event`): vybere se event a okno začátek–konec
  (místní čas prohlížeče, volitelný název plánu). Plán se uloží
  do tabulky `EventSchedule` v `users.db`, takže přežije restart;
  server každých 30 s (a při dotazu hry na lobby/time) kontroluje
  okna a v okně automaticky zapne naplánovaný herní čas, po
  skončení obnoví ručně nastavený čas. Aktivní plán má přednost
  před ručním nastavením – ruční čas se nemaže, jen se použije
  až po skončení plánu (dashboard to u ručního nastavení hlásí).
  Při překrývání plánů vyhrává ten s nejpozdějším začátkem.
  Plán jde vypnout/zapnout i smazat; vypnutí nebo smazání
  aktivního plánu hned obnoví ruční čas. API (jen admin):
  `GET|POST /dashboard/api/event/schedules`,
  `POST /dashboard/api/event/schedules/delete` a
  `POST /dashboard/api/event/schedules/toggle`; ruční
  `event/set` a `event/get` navíc vrací `manualLobbyTime`,
  `activeScheduleId` a `overridden`. Vytvoření/přepnutí/smazání
  i automatické zapnutí/vypnutí se zapisuje do audit logu.
- **Statistiky** v sekci **Statistiky** admin dashboardu
  (`/dashboard/stats?days=14` nebo `?days=30`): denní aktivní
  hráči (různí hráči s úspěšným přihlášením do hry, z tabulky
  `PlayerLogins`) a nové účty (datum vzniku účtu
  `UserData.CreatedAt`, zaznamenává se při vytvoření účtu)
  jako jednoduché SVG sloupcové grafy generované na serveru
  (bez JS knihoven), plus souhrny (připojení hráči, aktivní
  hráči za období, nové účty, účtů celkem). Dny jsou v UTC.
  Starší účty bez data vzniku se do nových účtů nepočítají
  a stránka jejich počet poznamená. Stejná data vrací API
  `GET /dashboard/api/stats?days=14|30` (jen admin).

### Uvítací donuty, denní odměna a žebříček hráčů

- **Uvítací donuty**: `welcome_donuts` v `config.toml`
  (výchozí `0` = vypnuto, chování jako dosud). Při kladné
  hodnotě se novému hráči jednou při vytvoření účtu – ať už
  přes connect (nový anonymní/e-mailový účet), nebo přes
  signup v user dashboardu – přičtou donuty navíc ke
  `starting_donuts`. Připisuje se přes `currency_store`
  (`donuts.txt` je zdroj pravdy, `.currency` se
  synchronizuje) a udělení eviduje tabulka `PlayerRewards`
  v `users.db`, takže se bonus nikdy nezdvojí. Existující
  účty bonus zpětně nedostanou.
- **Denní odměna**: `daily_reward_donuts` v `config.toml`
  (výchozí `0` = vypnuto). Při kladné hodnotě dostane hráč
  donuty za první přihlášení v daný den **UTC** – do hry
  přes connect i do user dashboardu; opakované přihlášení
  tentýž den (včetně obvyklé dvojice connect auth + token)
  nic nepřidá. Poslední den odměny (`YYYY-MM-DD`) eviduje
  tabulka `PlayerRewards` v `users.db` (aditivní tabulka,
  starší databáze i originální server ji ignorují). Nový
  hráč může tentýž den dostat uvítací donuty i denní
  odměnu. Připsání je best-effort: chyba přihlášení ani
  vytvoření účtu nikdy nezablokuje, jen se zaloguje.
  Změny obou hodnot platí po restartu; záporná hodnota
  znamená vypnuto.
- **Žebříček hráčů** v user dashboardu (`/userdash`, API
  `GET /userdash/api/leaderboard`, jen pro přihlášené):
  top 50 hráčů seřazených podle úrovně, zobrazuje se jen
  jméno a úroveň – žádné e-maily ani MayhemId. Úroveň se
  čte z land dat (`userData.level`, jinak
  `friendData.level`); hráč bez uloženého landu nebo bez
  úrovně v něm se zobrazí se zástupnou úrovní 1.
  Vypnout jde přes `leaderboard_enabled = false` (sekce se
  skryje a API vrací `enabled: false` bez dat); výchozí je
  zapnuto a změna platí po restartu.

### Avatary hráčů

- Hráč si v user dashboardu (sekce **Účet**) nahraje vlastní
  avatar – obrázek PNG, JPEG nebo WebP do 1 MB (formát se
  ověřuje podle magic bytes, ne přípony), může ho smazat
  a vidí náhled. Ukládá se do `data/<mayhemId>/avatar.<ext>`,
  takže ho zálohy dat vezmou automaticky.
- Server avatar servíruje na `GET /avatar/<mayhemId>`
  (veřejný obrázek, cache 5 minut). Hráč bez vlastního
  obrázku dostane výchozí SVG s počátečním písmenem jména,
  takže hra ani dashboard nikdy neukážou rozbitý obrázek.
  Avatar se ukazuje v hlavičce user dashboardu, v žebříčku
  (tam přes `/avatar/u/<jméno>`, aby žebříček dál neposílal
  MayhemId), u přátel a v admin správě hráčů (Hráči
  i Uživatelé).
- **Ve hře:** klient si avatary tahá z adresy avatar služby,
  kterou mu server posílá v directions (`avatars.url`)
  a ClientConfig (`OriginAvatarsUrl`) – původně EA Origin
  (`m.avatar.dm.origin.com`), kde naši hráči neexistují.
  Při zapnutých avatarech se obě adresy přepíšou na tento
  server (`http://<ip>:<port>/avatar`). Přesný formát cesty,
  jakou klient avatar vyžádá, zatím není ověřený reálným
  klientem; neznámý tvar cesty pod `/avatar/` se proto
  zaloguje (info, včetně query – vidět i v živé konzoli)
  a ID hráče se z ní zkusí vytáhnout (nejdelší číselná
  řada ověřená proti databázi), jinak se vrátí výchozí
  obrázek. Po prvním reálném testu s klientem tak půjde
  formát podle logu doladit.
- Vypnout jde přes `avatars_enabled = false` v `config.toml`
  (nebo `GSR_AVATARS_ENABLED`): upload i endpoint pak
  nefungují (404) a adresy pro klienta zůstanou původní
  EA Origin URL. Výchozí je zapnuto, změna platí po restartu.

## Provoz (Fáze 5)

- **Zálohy (modul 24):** ZIP adresáře `data/` včetně
  `data/users.db` + JSON metadata
  `backup_<ISO>_<reason>.{zip,json}` v `backup_directory`,
  formát i názvy jako originál. Automaticky: první záloha 5 s
  po startu (`auto-initial`), pak každých `backup_interval_ms`
  (výchozí 6 h, 0 = vypnuto), rotace na `max_backups`
  nejnovějších. Ručně přes dashboard (Backups) a API
  `/dashboard/api/backups/{list,create,delete,restore}`.
  Před zálohou se dělá WAL checkpoint a `users.db-wal`/`-shm`
  se do archivu nedávají. Originál balil i `user.db`
  z pracovního adresáře; tady je databáze uvnitř `data/`
  (legacy `user.db` v archivu se při obnově zapíše jako
  `data/users.db`). Obnova validuje položky archivu (žádný
  path traversal, symlinky ani cesty mimo `data/`, limity
  proti zip bombám), předem vytvoří zálohu `pre-restore`,
  ostatní požadavky po dobu obnovy čekají (maintenance zámek),
  po výměně dat se databáze znovu otevře a sessions se zruší.
  **Zálohy mimo server (volitelné, výchozí vypnuto):** při
  `backup_remote_type = "webdav"` se po vytvoření lokální
  zálohy (ruční, automatická i pre-update; interní
  `pre-restore` ne) kopie `.zip` + `.json` asynchronně a
  best-effort nahraje na WebDAV (`backup_remote_url`,
  `backup_remote_user`, `backup_remote_password` – maskované
  tajemství, lze i přes `GSR_BACKUP_REMOTE_PASSWORD`,
  `backup_remote_directory` se případně vytvoří přes MKCOL).
  Funguje s Nextcloud/ownCloud, Synology, Hetzner Storage
  Box apod.; doporučeno HTTPS (Basic auth). Selhání uploadu
  lokální zálohu nemaže ani server neshodí – zapíše se do
  logu a audit logu (`backup_remote_upload` /
  `backup_remote_upload_failed`, lokální selhání
  `backup_failed`). SFTP se záměrně nepodporuje: vyžadovalo
  by novou těžkou závislost (SSH klient) a správu ověřování
  host klíčů, WebDAV přes stávající reqwest pokrývá běžné
  případy bezpečněji. Při nastaveném `backup_alert_email`
  a zapnutém SMTP (`use_smtp`) server při selhání zálohy
  (lokální i uploadu) pošle upozornění e-mailem; výchozí
  prázdné = neposílat.
- **Cache souborů / DLC (modul 25):** JSON konfigurace
  (GameplayConfig, ClientConfig, directions) se čtou přes
  cache s LRU (max 1000 položek) a invalidací podle mtime/
  velikosti místo `fs.watch` originálu. DLC se servírují
  z `dlc_directory` pod `local_dlc_folder` (výchozí `/dlc`)
  jako v originálu; navíc se chybějící soubor při nastavené
  `dlc_upstream_url` stáhne jen z této URL (limit 512 MiB)
  a uloží do cache. Cesty se validují proti path traversal.
- **E-maily (modul 26):** ověřovací kód (identity
  `progreg/code` i user dashboard) posílá jeden modul přes
  lettre; předmět i tělo 1:1 jako nodemailer originálu.
  SMTP údaje jdou z konfigurace, nebo z prostředí
  `GSR_SMTP_HOST/PORT/USER/PASS`, `GSR_USE_SMTP` – heslo tak
  nemusí být v `config.toml`. Živé odeslání není ověřené
  (chybí SMTP přístupové údaje), šablona a validace adres
  jsou testované.
- **Kontrola integrity při startu:** po startu na pozadí
  (listening neblokuje) ověří databázi přes
  `PRAGMA integrity_check` a parsovatelnost všech town
  souborů `data/<mayhemId>/*.land` jako protobuf
  `LandMessage`. Výsledek v konzoli: OK zeleně, poškozené
  město žlutě (s cestou), problém databáze červeně; souhrn
  počtů na konci. Nic se nemaže ani automaticky neopravuje
  a server kvůli nálezu nespadne. Vypnout jde volbou
  `integrity_check_on_start = false` (nebo
  `GSR_INTEGRITY_CHECK_ON_START=false`).
- **Cache měst v paměti:** opakované načítání města
  (GET protoland vlastní i přátel, friendData, žebříček,
  export, inspectLand) jde přes LRU cache v paměti
  (výchozí limit 64 MiB, `town_cache_mb`, 0 = vypnuto,
  nebo `GSR_TOWN_CACHE_MB`). Disk zůstává zdrojem pravdy:
  uložení města, import i reset timerů zapisují vždy
  nejdřív na disk a teprve pak aktualizují cache, ruční
  editace town souboru se pozná podle mtime/velikosti,
  po obnově zálohy se cache vyčistí a zálohy i kontrola
  integrity čtou dál přímo z disku. Metriky
  `town_cache_hits_total`/`town_cache_misses_total`/
  `town_cache_entries`/`town_cache_bytes` v `/metrics`.
- **Metriky (modul 27):** `GET /metrics` ve formátu
  Prometheus přes metrics + metrics-exporter-prometheus.
  Názvy a labely jako prom-client originálu:
  `http_requests_total`, `http_request_duration_ms`
  (method/route/status, buckety 10–2000 ms; route je šablona
  routy, ne konkrétní URL) a `connected_users`. Navíc
  `server_uptime_seconds`, `backup_last_success_timestamp_seconds`,
  `file_cache_entries`, `file_cache_hits_total`,
  `backup_remote_uploads_total`,
  `file_cache_misses_total`, `emails_sent_total`,
  `dlc_requests_total`. Default `nodejs_*`/`process_*`
  metriky prom-clientu se neportují. Endpoint je standardně
  chráněný admin autentizací (Prometheus umí hlavičku
  `x-admin-key`), protože labely prozrazují routy a provoz;
  `metrics_require_admin = false` vrací veřejný endpoint
  originálu.

## Provozní poznámky a známá omezení

- Přepis je hotový ve všech 5 fázích (27 modulů). Co zbývá
  mimo přepis: **reálný end-to-end test s herním klientem**
  (připojení hry na tento server, login, načtení města) –
  ten zatím neproběhl, ověřené jsou jednotkové/integrační
  testy a smoke testy endpointů.
- Pro veřejný provoz zapni volitelné HTTPS (viz níže), nebo
  server postav za HTTPS reverse proxy; `admin_key` drž
  v tajnosti a zapni SMTP nebo TSTO API pro ověřovací kódy.
  CORS zůstává permisivní kvůli hernímu klientovi jako
  v originálu.
- SMTP ani TSTO odeslání kódů není ověřené živě; bez obojího
  se kód neposílá ani nekontroluje jako v originálu.
- Podpisový klíč id_token má výchozí veřejnou hodnotu
  z originálu, kterou klient očekává; změna může rozbít login.
- Directions JSON převzatý z originálu může při pushi na
  GitHub vyvolat upozornění secret scanningu (hodnota
  očekávaná herním klientem z veřejného originálu).

## CI a vydávání

- **CI** (`.github/workflows/ci.yml`): při každém pushi na `main`
  a v pull requestech GitHub Actions spustí `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` a `cargo test`,
  self-test ověření balíčků a sestaví + ověří Ubuntu balíček
  (obsah archivu a smoke test rozbaleného serveru) a bezpečnostní
  kontroly závislostí (`cargo audit`, `cargo deny` dle `deny.toml`,
  `cargo machete`). Závislosti týdně aktualizuje Dependabot,
  GitHub Actions jsou pinované na plné SHA a verze Rustu je
  pinovaná v `rust-toolchain.toml` (CI ji respektuje; Docker
  image používá Rust z `rust:1-slim-trixie`). Clippy
  `pedantic` + `nursery` běží v CI jen jako warn.
- **Release** (`.github/workflows/release.yml`): stačí vytvořit
  a pushnout tag verze, např. `v0.1.0-alpha.15` (nebo tag vytvořit
  v GitHub UI v sekci Releases → Draft a new release), a Actions
  sám zkompiluje Windows i Ubuntu balíčky, oba ověří skriptem
  `.github/scripts/verify_package.py` (očekávané soubory vč.
  launcheru, žádné položky lišící se jen velikostí písmen, žádné
  zakázané soubory jako `config.toml`/`data/users.db`, plus smoke
  test rozbaleného balíčku přes `GET /health`), spočítá `SHA256SUMS.txt`
  a publikuje GitHub Release (tagy s `alpha`/`beta`/`rc` jako
  pre-release, poznámky vezme ze sekce dané verze v `CHANGELOG.md`).
  Před vydáním nezapomeň zvýšit verzi v `Cargo.toml`
  a `launcher/Cargo.toml` a doplnit sekci do `CHANGELOG.md`.
- **Ověření původu balíčků**: ke každému release jsou přiložené
  SBOM soubory `sbom-server.cdx.json` a `sbom-launcher.cdx.json`
  (CycloneDX seznam závislostí) a balíčky i SBOM mají GitHub
  atestaci původu. Stažený balíček ověříš příkazem
  `gh attestation verify <soubor> -R markvart68-source/Project-Eden`
  (vyžaduje [GitHub CLI](https://cli.github.com/)); kontrolní
  součty jsou navíc v `SHA256SUMS.txt`.

## Docker

Nejjednodušší nasazení (třeba na VPS):

```bash
mkdir -p data dlc backups
touch config.toml
chmod -R a+rwX data dlc backups config.toml   # kontejner běží jako neprivilegovaný uživatel
docker compose up -d --build
```

- Server pak běží na portu **4242**, dashboard na
  `http://<adresa-serveru>:4242/dashboard`.
- **Admin klíč** najdeš po prvním startu v `config.toml`
  (položka `admin_key`) – soubor se mountuje z hostitele, takže
  úpravy konfigurace přežijí rebuild a stačí `docker compose restart`.
- **DLC soubory** nahraj do složky `dlc/` vedle `docker-compose.yml`.
- **Data hráčů** jsou v `data/`, **zálohy** v `backups/` – obojí
  na hostiteli, takže o ně při aktualizaci nepřijdeš.
- Stav: `docker compose ps` (healthcheck na `/health`),
  logy: `docker compose logs -f`.
- **Aktualizace:** `git pull && docker compose up -d --build`.
- Pro veřejný provoz zapni volitelné HTTPS (viz níže; v
  `docker-compose.yml` odkomentuj port 8443 a mount certifikátů),
  nebo dej před server HTTPS reverse proxy (např. Caddy), a
  nastav SMTP/TSTO v `config.toml`.

## Volitelné HTTPS

Výchozí je jen HTTP na `listen_port` (4242), protože herní
klient očekává HTTP – tak to zůstává, dokud HTTPS výslovně
nezapneš. Se zapnutým HTTPS přibude **druhý listener** na
`https_port` se stejnými routami (dashboard i API) a HTTP
běží dál, takže zapnutí HTTPS hru nerozbije:

```toml
https_enabled = true
https_port = 8443                 # musí se lišit od listen_port
https_cert_path = "cert.pem"      # řetěz certifikátů v PEM (fullchain.pem)
https_key_path = "key.pem"        # privátní klíč v PEM bez hesla (privkey.pem)
```

- Dashboard pak používej přes `https://<server>:8443/dashboard`.
  Cookies dashboardů (`adminSession`, `adminPending2fa`,
  `userToken`) mají při zapnutém HTTPS příznak `Secure`, takže
  přes HTTP adresu prohlížeč přihlášení neudrží – to je záměr.
- Certifikát si obstarej sám, např. Let's Encrypt (certbot)
  pro svou doménu; server certifikáty sám nevydává ani
  neobnovuje. Po obnově certifikátu server restartuj.
  Self-signed certifikát funguje taky, prohlížeč na něj ale
  bude varovat.
- Chybějící nebo neplatný certifikát/klíč při zapnutém HTTPS
  znamená **chybu při startu** se srozumitelnou hláškou –
  server nenastartuje vůbec, žádný tichý fallback na HTTP.
- Klíč drž v tajnosti a mimo zálohy dat (`data/`); cesty lze
  zadat i přes prostředí `GSR_HTTPS_ENABLED`, `GSR_HTTPS_PORT`,
  `GSR_HTTPS_CERT_PATH`, `GSR_HTTPS_KEY_PATH`. Změna platí po
  restartu. TLS běží přes rustls (HTTP/1.1); autoupdater,
  dashboard i Docker fungují dál jako dosud.
- V Dockeru odkomentuj v `docker-compose.yml` port `8443`
  a mount složky s certifikáty a cesty v `config.toml` nastav
  na mountnuté soubory. Healthcheck dál kontroluje HTTP
  `/health` uvnitř kontejneru.

## Autoupdater

Server umí po spuštění zkontrolovat, jestli na GitHubu není novější
release, a případně se sám aktualizovat. Kontrola proběhne **jen
jednou po startu** (asi 15 s po rozjezdu), za běhu se periodicky
nekontroluje – další kontrolu lze kdykoli spustit ručně v admin
dashboardu (General → Aktualizace → *Zkontrolovat aktualizace*,
případně *Aktualizovat nyní*).

Nastavení v `config.toml`:

```toml
auto_update = "check"      # "off" | "check" | "auto"
update_channel = "stable"  # "stable" | "alpha"
```

- **`check`** (výchozí) – na novou verzi jen upozorní v logu
  a v dashboardu. Výchozí je proto, že server se nemá sám
  restartovat bez souhlasu provozovatele.
- **`auto`** – balíček pro aktuální OS se stáhne, ověří se jeho
  SHA256 proti `SHA256SUMS.txt` z release, vytvoří se záloha dat
  (`pre-update`), binárka se nahradí (na Windows přes přejmenování
  běžícího exe na `.old`, uklidí se při příštím startu; aktualizuje
  se i donut launcher) a server se graceful restartuje. Config,
  data, DLC ani zálohy se aktualizací nemění.
- **`off`** – nekontroluje se nic (ruční kontrola z dashboardu
  funguje dál).
- **Kanál `stable`** bere jen stabilní release, **`alpha`** i
  pre-release (alpha/beta/rc). Dokud vycházejí jen alpha verze,
  je pro aktualizace potřeba kanál `alpha`.
- Aktualizace se stahují vždy jen z oficiálního repozitáře
  `markvart68-source/Project-Eden`, který je pevně
  zadrátovaný v kódu a v konfiguraci nejde změnit.
- Repozitář je **veřejný**, takže aktualizace fungují bez
  jakéhokoli GitHub tokenu – uživatel nic nenastavuje.
- V **Dockeru** se binárka neaktualizuje (režim `auto` se chová
  jako `check`) – aktualizace patří do nového image:
  `git pull && docker compose up -d --build`.
- Chyba kontroly/instalace server nikdy neshodí, jen se zaloguje
  a ukáže v dashboardu. Stažené balíčky se rozbalují do
  `updates/<verze>/`.

## Discord Rich Presence

Volitelné, výchozí vypnuté. Když server běží na počítači, kde
běží i Discord klient, umí v něm nastavit Rich Presence aktivitu
(„Playing …“ u tvého profilu): vestavěný text aktivity a jako stav
počet online hráčů a verzi serveru, s časem od startu serveru.
Aktualizuje se každých 30 s a při změně počtu hráčů. Komunikace
jde přes lokální Discord IPC (unix socket `discord-ipc-0..9`,
na Windows named pipe `\\.\pipe\discord-ipc-N`), žádný token
ani bot není potřeba. V Dockeru nebo na vzdáleném serveru bez
Discord klienta nemá zapnutí smysl.

Nastavení v `config.toml`:

```toml
discord_presence_enabled = true
```

Discord aplikace i text aktivity („Hosting Project Eden TSTO
server by Avariss“) jsou vestavěné přímo v projektu
(hardcodované), takže stačí zapnout
`discord_presence_enabled = true` (lze i přes prostředí
`GSR_DISCORD_PRESENCE_ENABLED`), restartovat server a mít
spuštěný Discord klient na stejném počítači (a v Discordu
zapnuté „Display current activity“). Staré klíče
`discord_app_id` a `discord_presence_text` ve starším
`config.toml` se ignorují, ničemu nevadí.

Selhání nikdy neovlivní běh serveru: neběžící Discord se jen
zaloguje (bez opakovaného spamu)
a připojení se zkouší znovu s rostoucím odstupem, takže po
spuštění Discordu se aktivita nastaví sama.
