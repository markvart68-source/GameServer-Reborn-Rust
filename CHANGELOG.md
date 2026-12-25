# Changelog

## Unreleased

- **LRU cache měst v paměti**: opakované načítání města
  (GET protoland vlastní i přátel, friendData, žebříček,
  export, inspectLand) nově jde přes LRU cache v paměti
  s konfigurovatelným limitem (`town_cache_mb`, výchozí
  64 MiB, 0 = vypnuto, env `GSR_TOWN_CACHE_MB`). Disk
  zůstává zdrojem pravdy: uložení, import i reset timerů
  zapisují vždy nejdřív na disk a pak aktualizují cache
  (write-through), ruční editace town souboru se pozná
  podle mtime/velikosti, smazání účtu/města položku
  invaliduje, po obnově zálohy se cache celá vyčistí
  a zálohy i kontrola integrity čtou dál z disku.
  Metriky hit/miss/entries/bytes v `/metrics`. Vlastní
  implementace bez nové závislosti.

## v0.1.0-alpha.15 — 2026-12-25

- **Dávka 4 – SBOM a atestace release**: release workflow nově
  ke každému vydání přikládá SBOM soubory
  `sbom-server.cdx.json` a `sbom-launcher.cdx.json` (CycloneDX
  seznam závislostí přes `cargo-cyclonedx`), zahrnuje je do
  `SHA256SUMS.txt` a balíčky i SBOM opatřuje GitHub atestací
  původu (`actions/attest-build-provenance`); ověření:
  `gh attestation verify <soubor> -R markvart68-source/Project-Eden`.
  Mimalloc jako globální alokátor změřen a **nenasazen**:
  propustnost `/health` stejná v rámci šumu (~4 200 req/s),
  ale RSS po startu ~22–23 MB místo ~15 MB a binárka o ~0,5 MB
  větší – pro malý server se nevyplatí. PGO posouzeno a odloženo:
  dvoufázový build s profdata v release workflow (vč. Windows)
  je složitý a ověřitelný až při vydání; přínos u I/O-bound
  serveru nejistý.

- **Dávka 3 – toolchain a kvalita kódu**: `rust-toolchain.toml`
  pinuje Rust 1.100.1 pro lokální vývoj i CI (platí i pro
  launcher; Docker image soubor nekopíruje a používá Rust
  z `rust:1-slim-trixie`), tokio už nepoužívá features `full`,
  jen reálně potřebné (`fs`, `io-util`, `macros`, `net`,
  `rt-multi-thread`, `signal`, `sync`, `time`), a CI navíc
  pouští clippy `pedantic` + `nursery` jen jako warn
  (hlučné dokumentační linty povolené, CI neshodí).
  Triviální pedantic nálezy opraveny, chování beze změny.

- **Bezpečnostní dávka 2**: server i launcher mají
  `#![forbid(unsafe_code)]` (jediné unsafe `set_var` ve
  firewallu nahrazeno předáním `GSR_FIREWALL_DONE` jen
  restartovanému procesu), dashboardy posílají bezpečnostní
  hlavičky (CSP zakazující externí zdroje a vkládání do
  rámu, `nosniff`, `Referrer-Policy`, `Permissions-Policy`;
  herní API bez nich) a hesla/kódy/TOTP secret se v paměti
  drží jako `Zeroizing` a po použití přepíšou; Debug výpis
  konfigurace tajemství rediguje.

- **Bezpečnostní kontroly v CI**: nový job `cargo audit` +
  `cargo deny check` (pravidla v `deny.toml` – zranitelnosti,
  licence, jen crates.io) + `cargo machete` pro server i launcher,
  Dependabot pro týdenní aktualizace závislostí a GitHub Actions
  pinované na plné SHA. Jediný nález: neudržovaný `basic-toml`
  jako tranzitivní závislost askama (jen build-time), zdokumentovaná
  výjimka v `deny.toml`.

## v0.1.0-alpha.14 — 2026-12-25

- **Kontrola integrity při startu**: po startu na pozadí
  ověří databázi (`PRAGMA integrity_check`, samostatné
  read-only spojení) a parsovatelnost town souborů
  `data/<mayhemId>/*.land`; výsledek v barevné konzoli
  (OK zeleně, poškozené město žlutě, problém databáze
  červeně). Start neblokuje, nic nemaže/neopravuje, server
  kvůli nálezu nespadne. Vypnutí:
  `integrity_check_on_start = false` /
  `GSR_INTEGRITY_CHECK_ON_START=false`.

## v0.1.0-alpha.13 — 2026-12-25

- **Oprava Docker buildu**: Dockerfile nově kopíruje
  `launcher/assets/donut.ico.b64`, kterou server `build.rs` od
  alpha.11 potřebuje pro ikonu Windows exe; bez ní image
  nešla sestavit.

- **Automatické ověření balíčků v CI/release**: po zabalení se
  archiv zkontroluje skriptem `.github/scripts/verify_package.py` –
  musí obsahovat všechny očekávané soubory (server, na Windows i
  launcher `Project-Eden.exe`, start skripty, `configs/`,
  `directions/`, `dlc/README.txt`, `data/README.txt`,
  `config.example.toml`, README, CHANGELOG, LICENSE; na Ubuntu i
  systemd službu), nesmí obsahovat položky lišící se jen velikostí
  písmen (na Windows by se přepsaly – bug z alpha.9) ani zakázané
  soubory (`config.toml`, `data/users.db`, `latest.log`, `*.old`).
  Následuje smoke test: balíček se rozbalí do čistého adresáře,
  server se spustí na nestandardním portu, ověří se `GET /health`
  a vytvoření `config.toml`, `data/` a `dlc/`. V release workflow
  běží ověření pro oba balíčky před nahráním assetů, v CI při
  každém pushi self-test ověření (syntetické archivy) a ověření
  Ubuntu balíčku.

## v0.1.0-alpha.12 — 2026-12-24

- **Barevná konzole**: řádky živé konzole v dashboardu i
  terminálového výstupu serveru jsou barevné podle kategorie –
  zelená = běžné zprávy, které lze ignorovat, žlutá =
  varování, modrá = přátelé, červená = chyby a selhání,
  bílá = ostatní (debug/trace, ve světlém režimu tmavý
  ekvivalent). Priorita error > warn > friends > info.
  Nad konzolí je legenda barev a filtr „Jen přátelé“; SSE
  payload nově nese pole `category`. Terminál barví jen na
  TTY a respektuje `NO_COLOR`, `latest.log` i JSON výstup
  zůstávají bez barev.

## v0.1.0-alpha.11 — 2026-12-24

- **Windows Firewall se nastaví sám**: při spuštění přes launcher
  i přímo `project-eden-server.exe` se zkontroluje příchozí TCP
  pravidlo „Project Eden (<port>)“ pro `listen_port` (a
  `https_port` při zapnutém HTTPS) a když chybí, přidá se přes
  `netsh`, bez práv správce s jedním UAC dotazem. Odmítnutí
  start neblokuje, existující pravidlo = žádný dotaz. Vypnout
  jde `windows_firewall = false` v configu nebo
  `GSR_NO_FIREWALL=1`; jako služba se přeskočí.
- **Donut ikona i v server exe**: `project-eden-server.exe` dřív
  žádnou ikonu neměl (měla ji jen launcher `Project-Eden.exe`),
  takže se ukazovala generická Windows ikona. Teď mají donut
  ikonu i verzi oba exe.
- **Dashboard se otevírá spolehlivě**: launcher dřív čekal fixní
  2 s a otevíral přes `cmd /C start`, takže při pomalém startu
  naskočila chybová stránka, případně se neotevřelo nic. Teď
  čeká, až server odpoví na `/health` (max 30 s), otevírá přes
  `rundll32` a port bere z `config.toml` místo natvrdo 4242.

## v0.1.0-alpha.10 — 2026-12-24

- Oprava Windows balíčku: server se teď jmenuje
  `project-eden-server.exe`, protože `project-eden.exe` se na
  Windows (nerozlišuje velikost písmen) přepisoval s launcherem
  `Project-Eden.exe` a v balíčku tak donut launcher chyběl.
  Balíček nově obsahuje oba exe; launcher, skripty i autoupdater
  nový název znají a staré názvy berou jako fallback. Na Linuxu
  se binárka jmenuje `project-eden-server`.

## v0.1.0-alpha.9 — 2026-12-24

- Složka `data/` je teď v repozitáři i v balíčcích stejně jako
  `dlc/` (s `data/README.txt` česky i anglicky), takže je hned po
  rozbalení vidět, kam server ukládá `users.db` a složky hráčů.
  Server si ji dál vytváří sám při prvním startu, pokud chybí.

## v0.1.0-alpha.8 — 2026-12-24

- **Anglická verze README** (`README.en.md`) jako plné zrcadlo
  českého README s přepínačem jazyků nahoře; anglické komentáře
  přidané i do `config.example.toml` a `dlc/README.txt`.
- **Discord aplikace je vestavěná v projektu**: ID oficiální
  aplikace Project Eden (1585536383026466908) i text aktivity
  „Hosting Project Eden TSTO server by Avariss“ jsou
  hardcodované natvrdo, takže pro Rich Presence stačí zapnout
  `discord_presence_enabled = true` – jediný přepínač,
  provozovatel nemusí zakládat vlastní aplikaci ani nic
  dalšího nastavovat. Staré klíče `discord_app_id` a
  `discord_presence_text` v konfiguraci se ignorují. Funkce
  zůstává výchozí vypnutá.
- Oprava hlavičky user dashboardu: po nahrání avataru se už
  vedle něj neukazuje i kolečko s počátečním písmenem jména
  (CSS `.ud-avatar` přebíjelo atribut `hidden`). Ukázky
  v README jsou pořízené znovu v tmavém režimu a s avatary
  demo hráčů.

## v0.1.0-alpha.7 — 2026-12-24

- **Avatary hráčů** i pro hru: hráč si v user dashboardu
  (sekce Účet) nahraje vlastní obrázek (PNG/JPEG/WebP podle
  magic bytes, max. 1 MB) do `data/<mayhemId>/avatar.<ext>`
  (zálohy ho vezmou automaticky), může ho smazat a vidí
  náhled. Server avatar servíruje na `GET /avatar/<mayhemId>`
  (bez vlastního obrázku výchozí SVG s iniciálou, takže hra
  ani dashboard neukážou rozbitý obrázek) a ukazuje ho
  v hlavičce user dashboardu, žebříčku, přátelích a admin
  správě hráčů (Hráči i Uživatelé). Hernímu klientovi se
  adresa avatar služby přepisuje na tento server
  (`<server>/avatar`) v directions (`avatars.url`)
  i ClientConfig (`OriginAvatarsUrl`) místo EA Origin, kde
  naši hráči neexistují; neznámý tvar cesty pod `/avatar/`
  se zaloguje a ID hráče se z ní zkusí vytáhnout, takže při
  reálném testu s klientem uvidíme v konzoli přesný formát.
  Vypnout jde přes `avatars_enabled = false` (pak endpoint
  vrací 404 a adresy zůstanou původní Origin URL).

## v0.1.0-alpha.6 — 2026-12-24

- **Předělaný user dashboard** (`/userdash` včetně přihlášení
  a registrace): místo textu přes celostránkový obrázek pozadí
  jsou sekce v kartách s pevným pozadím ve stylu admin
  dashboardu (hlavička s uživatelem – obrázek jen jako banner
  s překryvem, Účet, Moje město s exportem/importem, Žebříček,
  Přátelé a vizuálně oddělená nebezpečná zóna se smazáním
  účtu). Čeština/angličtina a světlý/tmavý režim přes stejné
  cookies `dash_lang` / `dash_theme` a přepínače jako admin
  dashboard, mobilně responzivní. Funkce, formuláře, endpointy
  i názvy polí beze změny.

## v0.1.0-alpha.5 — 2026-12-24

- **Živá konzole** v admin dashboardu (`/dashboard/console`):
  živý stream log řádků přes SSE
  (`GET /dashboard/api/console/stream`, jen přihlášený účet
  dashboardu) z tracing layeru – při připojení posledních
  500 řádků z ring bufferu, pak nové řádky v reálném čase.
  Filtr podle úrovně (chyby / varování a chyby / info
  a výše), hledání v textu, pauza s počtem čekajících
  řádků, automatické posouvání (ruční odscrollování ho
  vypne) a vymazání zobrazení jen v prohlížeči. Bez
  příkazového vstupu. Čeština/angličtina a světlý/tmavý
  režim jako zbytek dashboardu, mobilně responzivní.
  Pomalý klient o řádky přijde a dostane hlášku
  o vynechání – logování ani server nikdy neblokuje.

## v0.1.0-alpha.4 — 2026-12-24

- **Přejmenování na Project Eden** (původně GameServer-Reborn-Rust):
  binárka `project-eden`, launcher `Project-Eden.exe`, balíčky
  `Project-Eden-<verze>-...`, repozitář `markvart68-source/Project-Eden`.
  Config klíče, `GSR_*` env proměnné i datové formáty zůstávají
  kompatibilní; autoupdater zvládne i staré názvy binárek/balíčků.

- Discord Rich Presence (volitelné, výchozí vypnuto):
  `discord_presence_enabled = true` + `discord_app_id` (ID
  vlastní aplikace z Discord Developer Portal, její název se
  ukáže jako název aktivity) nastaví přes lokální Discord IPC
  (unix socket `discord-ipc-0..9`, Windows named pipe) aktivitu
  v Discord klientovi na stejném počítači – `details` z
  `discord_presence_text` (výchozí „Hosting Project Eden TSTO
  server by Avariss“), `state` = počet online hráčů a verze
  serveru, aktualizace každých 30 s a při změně počtu hráčů,
  reconnect s rostoucím odstupem. Protokol je implementovaný
  ručně bez nové závislosti; neběžící Discord ani špatné app ID
  server nikdy neshodí ani nezpomalí, jen se zaloguje bez spamu.

- Více účtů admin dashboardu s rolemi: `admin` smí vše,
  `moderator` jen čtení a bezpečné akce (ban/whitelist,
  donuty, reset timerů, event a jeho plánování, vytvoření
  zálohy, vlastní heslo/2FA) – konfigurace, restore/mazání,
  hromadné akce, start/stop/restart, aktualizace a správa
  účtů vrací moderátorovi 403 (vynuceno na serveru, menu
  a tlačítka se mu navíc skryjí). Stávající účet se aditivní
  migrací `AdminAccount` stane prvním adminem (heslo i 2FA
  beze změny). Admin přidává účty v Zabezpečení pozvánkou
  s jednorázovým odkazem `/dashboard/invite?token=…`
  (platnost 7 dní, v DB jen SHA-256 hash tokenu), heslo si
  pozvaný nastaví sám; tamtéž mění role a odebírá účty
  (vlastní roli/účet změnit nelze, posledního admina nelze
  degradovat ani smazat, změny platí okamžitě i pro
  existující session). 2FA i heslo per účet, `x-admin-key`
  má práva plného admina, audit log nově nese aktéra i roli
  (včetně pozvánek a změn účtů). Setup funguje dál jen bez
  jakéhokoli účtu; `admin_reset = true` při startu smaže
  všechny účty a nabídne nový setup.

- Volitelné HTTPS (výchozí vypnuto, HTTP pro herního klienta
  beze změny): `https_enabled = true` přidá druhý TLS listener
  (rustls) na `https_port` (výchozí 8443, musí se lišit od
  `listen_port`) se stejnými routami, HTTP běží dál.
  Certifikát a klíč v PEM přes `https_cert_path` /
  `https_key_path` (i přes `GSR_HTTPS_*` prostředí); chybějící
  nebo neplatný certifikát/klíč = srozumitelná chyba při
  startu, žádný tichý fallback na HTTP. Cookies dashboardů
  (`adminSession`, `adminPending2fa`, `userToken`) mají při
  zapnutém HTTPS příznak `Secure`, bez HTTPS jako dosud.
  V Dockeru stačí odkomentovat port 8443 a mount certifikátů
  v `docker-compose.yml`.

- Zálohy mimo server (volitelné, výchozí vypnuto):
  `backup_remote_type = "webdav"` nahraje po vytvoření lokální
  zálohy (ruční, automatická i pre-update) kopii `.zip` +
  `.json` asynchronně a best-effort na WebDAV
  (`backup_remote_url`/`_user`/`_password`/`_directory`,
  heslo maskované v config API a zadatelné přes
  `GSR_BACKUP_REMOTE_PASSWORD`, chybějící vzdálený adresář se
  zkusí vytvořit přes MKCOL). Selhání uploadu lokální zálohu
  ani běh serveru neovlivní – log, audit
  (`backup_remote_upload`/`_failed`, lokální selhání
  `backup_failed`) a metrika `backup_remote_uploads_total`.
  SFTP záměrně nepodporováno (nová těžká závislost + správa
  host klíčů; WebDAV přes stávající reqwest stačí). Při
  nastaveném `backup_alert_email` a zapnutém SMTP server při
  selhání zálohy (lokální i uploadu) pošle upozornění
  e-mailem; výchozí prázdné = neposílat.

- Pohodlí dashboardu: čeština/angličtina v admin dashboardu
  (přepínač v menu, cookie `dash_lang`, výchozí čeština;
  přeložené menu, nadpisy, tlačítka, hlavní popisky a úvodní
  texty všech admin stránek včetně login/setup, průvodce
  prvním spuštěním a hlavní dynamická tlačítka v tabulkách;
  odpovědi API, názvy config klíčů, obsah logů/auditu a některé
  JS hlášky zůstávají nepřeložené) a světlý/tmavý režim
  (přepínač, cookie `dash_theme`, CSS proměnné; výchozí
  automaticky podle `prefers-color-scheme`). Import města
  z originálu jedním kliknutím v sekci Uložená města
  u vybraného hráče (i v user dashboardu pro vlastní město)
  s návodem: soubor `.land` se před uložením ověří jako platný
  `LandMessage` (max. 50 MiB, neplatný se odmítne a původní
  město zůstane), původní město se zálohuje vedle něj jako
  `<soubor>.bak-<čas>` a zápis je atomický.

- Hráči: uvítací donuty (`welcome_donuts`, výchozí `0` =
  vypnuto; jednou při vytvoření účtu přes connect i userdash
  signup, navíc ke `starting_donuts`, přes `currency_store`),
  denní odměna (`daily_reward_donuts`, výchozí `0` = vypnuto;
  za první přihlášení v daný den UTC do hry i user
  dashboardu, opakované přihlášení nezdvojí) a žebříček
  hráčů v user dashboardu (`leaderboard_enabled`, výchozí
  zapnuto; API `GET /userdash/api/leaderboard` jen pro
  přihlášené, top 50, jen jméno + úroveň z land dat
  `userData.level`/`friendData.level`, bez landu zástupná
  úroveň 1, žádné e-maily/MayhemId). Evidence odměn je
  v nové aditivní tabulce `PlayerRewards` v `users.db`
  (kompatibilní se staršími databázemi); připsání je
  best-effort a nikdy neblokuje přihlášení ani vytvoření
  účtu.

- Plánování eventů od–do v dashboardu **Event**
  (`/dashboard/event`, API `GET|POST /dashboard/api/event/schedules`,
  `POST .../event/schedules/delete` a `.../toggle`, jen admin):
  plán (event + okno začátek–konec) se ukládá do tabulky
  `EventSchedule` v `users.db` a přežije restart. Server okno
  každých 30 s kontroluje, v okně automaticky zapne naplánovaný
  herní čas a po skončení obnoví ručně nastavený čas – ruční
  event funguje jako dosud, aktivní plán má jen přednost
  (`event/get` a `event/set` nově vrací `manualLobbyTime`,
  `activeScheduleId`, `overridden`). Při překryvu vyhrává plán
  s nejpozdějším začátkem; vypnutí/smazání aktivního plánu hned
  obnoví ruční čas. Vytvoření/přepnutí/smazání i automatické
  zapnutí/vypnutí (actor `system`) se zapisuje do audit logu.
- Statistiky v dashboardu **Statistiky** (`/dashboard/stats`,
  API `GET /dashboard/api/stats?days=14|30`, jen admin): denní
  aktivní hráči (různí hráči s úspěšným přihlášením, z tabulky
  `PlayerLogins`) a nové účty za posledních 14/30 dní jako
  jednoduché SVG sloupcové grafy generované na serveru bez JS
  knihoven, plus souhrny. Nové účty se počítají z nového sloupce
  `UserData.CreatedAt` (plní se při vytvoření účtu; starší účty
  bez data vzniku se nepočítají a stránka to poznamená).
  Dny jsou v UTC.

- TSTO integrace ověřena proti dokumentaci tsto.app: sendCode
  posílá i parametr `username`, endpoint je `https://tsto.app`
  (dřív `api.tsto.app`), API klíč se nikdy neloguje. Nově
  tlačítko „Ověřit TSTO klíč“ v dashboardu (handshake, jen
  admin, cache 5 min) a wipeNotice e-mail při smazání účtu
  (`tsto_wipe_notice_enabled`, výchozí zapnuto s TSTO API,
  best-effort). Tvrdý ban: banovaný hráč nesmí volat ani
  herní API s dříve vydaným tokenem (403).

- Hromadné admin akce (dashboard **Hromadné akce**
  `/dashboard/bulk`, API `/dashboard/api/bulk/donuts`
  a `/dashboard/api/bulk/reset-timers`, jen admin, audit log):
  přidat/odebrat/nastavit donuty všem hráčům, nebo vybraným
  (seznam MayhemId), a reset denních friend timerů všem/
  vybraným. Donuty jdou přes `currency_store` (`donuts.txt`
  je zdroj pravdy). Akce vyžaduje potvrzení (`confirm: true`),
  validuje vstupy a výsledek hlásí, kolika hráčů se dotkla
  a u kterých selhala (částečné chyby ostatní nezastaví).
- Ban a whitelist hráčů (tabulka `PlayerAccess` v `users.db`,
  dashboard Users): ban s povinným důvodem ukončí session
  hráče a connect login (`/connect/auth`, `/connect/token`
  i `tokeninfo`) mu vrací 403 s důvodem, dokud admin ban
  nezruší. Whitelist režim `whitelist_enabled` v configu
  (výchozí `false` = přihlášení beze změny; `true` = do hry
  se přihlásí jen hráči na whitelistu, příznak jde nastavit
  předem). Nový anonymní účet při zapnutém whitelistu vznikne,
  ale nepřihlásí se, dokud ho admin na whitelist nepřidá.
- Přehled přihlášení hráčů (tabulka `PlayerLogins`, dashboard
  **Přihlášení** `/dashboard/logins`, API
  `GET /dashboard/api/logins?limit=200&mayhemId=...`, jen
  admin): kdy, kdo (MayhemId/UserId/jméno), IP pokud je známá
  (`x-forwarded-for`, jinak adresa spojení), metoda
  (connect auth/token) a výsledek (`ok` / `banned` /
  `not_whitelisted`), s filtrem podle hráče. Bez tokenů
  a hesel; drží se posledních 10 000 záznamů.

- Veřejná status stránka `/status` (JSON na `/status.json` nebo
  `/status?format=json`): název serveru (`server_name`
  v configu), online/offline stav, počet připojených hráčů,
  verze a uptime. Bez citlivých dat a bez dotazu do databáze.
  Vypnutí přes `status_page_enabled = false` (endpoint pak
  vrací 404); výchozí je zapnuto. Vypnutý server (dashboard
  Stop) stránka nahlásí jako offline.
- Průvodce prvním spuštěním v admin dashboardu: checklist na
  hlavní stránce (General) – admin účet vytvořen, SMTP/TSTO
  nastaveno, DLC složka existuje a obsahuje soubory, zálohy
  zapnuté a poslední záloha proběhla, autoupdate režim/kanál.
  U nesplněných položek je návod a odkaz na příslušnou sekci;
  po splnění všeho se zobrazí jen potvrzení, že je hotovo.
- Rate limiting herního API a ověřovacích kódů (konfigurovatelné
  v `config.toml`, 0 = vypnuto): herní API max. 600 requestů/min
  na IP (`rate_limit_game_per_minute`, vysoko nad běžným hraním),
  odesílání ověřovacích kódů (progreg/code + userdash sendCode)
  max. 5 kódů/10 min na e-mail a 20/10 min na IP
  (`rate_limit_code_email_per_10_minutes`,
  `rate_limit_code_ip_per_10_minutes`). Při překročení 429
  s `Retry-After`. Dashboard, DLC stahování ani `/health`
  se neomezují.
- Audit log admin akcí: tabulka `AdminAuditLog` v `users.db`
  (kdo – e-mail admina nebo `x-admin-key`, co, kdy, detail bez
  citlivých dat; drží se posledních 10 000 záznamů). Loguje se
  setup/login/logout, změna hesla a 2FA, změny konfigurace
  (jen názvy klíčů), start/stop/restart, zálohy
  (create/delete/restore), update check/apply, uživatelské
  akce (úprava, mazání, donuty, reset timerů, savefiles)
  a změny eventu. Zobrazení v dashboardu v sekci Audit log
  (`/dashboard/audit`, API `/dashboard/api/audit`).
- Přihlášení do admin dashboardu e-mailem a heslem místo
  `admin_key`: setup admin účtu při prvním spuštění (heslo jen
  jako argon2id hash v `users.db`), volitelné dvoufázové ověření
  TOTP (QR kód, secret, 8 jednorázových záložních kódů), změna
  hesla a správa 2FA v sekci Zabezpečení, rate limiting
  přihlášení (zámek IP i e-mailu po 5 neúspěších).
  `admin_key` zůstává jen pro API hlavičku `x-admin-key`;
  nouzový reset účtu přes `admin_reset = true` v configu.
- Autoupdater: kontrola nové verze na GitHubu jednou po spuštění
  serveru (ne periodicky). Režimy `auto_update = "off" | "check" |
  "auto"` (výchozí `check` – jen upozornění v logu a dashboardu),
  kanály `update_channel = "stable" | "alpha"`. Repozitář je
  veřejný, takže žádný GitHub token není potřeba. Režim `auto`
  stáhne balíček, ověří SHA256, zálohuje data, nahradí binárku
  a restartuje server; v Dockeru se chová jako `check`.
  Ruční kontrola a aktualizace v admin dashboardu (General).

## v0.1.0-alpha.3 — 2026-12-24

- Donuty v editovatelném `data/<mayhemId>/donuts.txt`
  (klíč=hodnota): ruční úprava `balance` se projeví bez restartu,
  `.currency` protobuf se dál udržuje synchronizovaný a existující
  hráči se migrují automaticky. Neplatný txt server neshodí.
- Docker: `Dockerfile` (multi-stage, neprivilegovaný uživatel,
  healthcheck) a `docker-compose.yml` s volumes pro data, dlc,
  backups a config.toml – `docker compose up -d --build`.
  Builder i runtime jsou pinované na Debian trixie
  (`rust:1-slim-trixie` + `debian:trixie-slim`); s bookworm
  runtime binárka padala na chybějící verzi glibc.
- GitHub Actions CI (fmt, clippy, testy při pushi na main a v PR)
  a automatické release: po pushi tagu `v*` se sami zkompilují
  Windows/Ubuntu balíčky a publikuje GitHub Release.

## v0.1.0-alpha.2 — 2026-12-24

- Přidána složka `dlc/` do repozitáře i do obou balíčků (v alpha.1
  chyběla); sem patří DLC soubory hry, server je servíruje na `/dlc/...`.
- Server si DLC složku (`dlc_directory` z configu) při startu sám vytvoří,
  pokud neexistuje a `serve_dlcs_locally = true`.

## v0.1.0-alpha.1 — 2026-12-23

První alpha vydání vlastní verze GameServer-Reborn přepsané do Rustu bez
Node.js. Přepis je kompletní (27/27 modulů originálu v 5 fázích):

- **Fáze 1 · Jádro** — tokio + axum server, `config.toml`, SQLite databáze
  uživatelů (WAL, schéma kompatibilní s originálem), protobuf zprávy (prost),
  logování (tracing), sessions.
- **Fáze 2 · Herní API** — land, přátelé, pozvánky, měna a odměny, eventy,
  admin herní akce, gameplay/client config, uživatelé a statistiky,
  director/user platform, telemetrie a tracking.
- **Fáze 3 · Auth a proxy** — connect/token přihlášení (tokeny jako originál,
  id_token jako HS256 JWT), probe, identity proxy, sledování návštěv přátel.
- **Fáze 4 · Dashboardy** — admin dashboard na `/dashboard`, user dashboard
  na `/userdash` a sdílené dashboard API; zabezpečené admin přihlášení přes
  `admin_key` a server-side session cookie.
- **Fáze 5 · Provoz** — zálohy (ZIP + metadata, plánovač, rotace, bezpečná
  obnova), cache souborů a DLC, e-mailový modul, Prometheus metriky na
  `/metrics`, logování do `latest.log` s rotací.

### Spouštěče a balíčky

- Windows: `GameServer-Reborn.exe` (spouštěč s ikonou čokoládového donutu)
  a `start-windows.bat`.
- Ubuntu: `setup-ubuntu.sh`, `start-ubuntu.sh` a systemd služba
  `deploy/gameserver-reborn.service`.
- Balíčky: `GameServer-Reborn-v0.1.0-alpha.1-windows-x64.zip` a
  `GameServer-Reborn-v0.1.0-alpha.1-ubuntu-x64.tar.gz` (+ `SHA256SUMS.txt`).

Při prvním startu si server sám vytvoří `config.toml` s vygenerovaným
`admin_key` a databázi `data/users.db`. Dashboard běží na
http://localhost:4242/dashboard.

### Známá omezení

- Zatím neproběhl reálný end-to-end test s herním klientem.
- Odesílání ověřovacích kódů přes SMTP ani TSTO API není ověřené živě;
  bez zapnutého SMTP/TSTO se kód neposílá ani nekontroluje (jako v originálu).
- Pro veřejný provoz je potřeba HTTPS reverse proxy (cookies nemají příznak
  `Secure`, aby dashboard fungoval i lokálně přes HTTP), tajný `admin_key`
  a zapnuté SMTP/TSTO.
- Výchozí `jwt_secret` je veřejná hodnota z originálu, kterou herní klient
  očekává; její změna může rozbít přihlášení.
