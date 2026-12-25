# Project Eden

[Čeština](README.md) | **English**

A private server for The Simpsons™: Tapped Out in Rust. The project was
originally called **GameServer-Reborn-Rust** and is a custom version of
[StormFusions/GameServer-Reborn](https://github.com/StormFusions/GameServer-Reborn)
(a private server for The Simpsons™: Tapped Out) rewritten in **Rust
without Node.js**. Both the original project and this version are
licensed under **GPL-3.0** (see `LICENSE`).

## Alpha release v0.1.0-alpha.15

The current alpha version (25 Dec 2026) is compiled and packaged for
Windows and Ubuntu, with no need to install Rust:

- `Project-Eden-v0.1.0-alpha.15-windows-x64.zip` – unzip and
  double-click `Project-Eden.exe` (the launcher with the chocolate
  donut icon; the server itself is `project-eden-server.exe`);
  the dashboard opens in your browser.
- `Project-Eden-v0.1.0-alpha.15-ubuntu-x64.tar.gz` – unzip and run
  `./start-ubuntu.sh`.
- `SHA256SUMS.txt` – package checksums.
- `sbom-server.cdx.json` and `sbom-launcher.cdx.json` – SBOMs
  (CycloneDX dependency lists); the packages and SBOMs carry a
  GitHub build-provenance attestation.

The packages are in the **Releases** section of this repository:
[v0.1.0-alpha.15](https://github.com/markvart68-source/Project-Eden/releases/tag/v0.1.0-alpha.15).
What the alpha contains and its known limitations are described in
[CHANGELOG.md](CHANGELOG.md) (in Czech). Note: there has been no
end-to-end test with the game client yet, and sending verification
codes via SMTP/TSTO has not been verified live.

## Screenshots

Admin dashboard – server overview, first-run guide and updates:

![Admin dashboard](docs/screenshots/admin-dashboard.png)

Live console – server logs in real time right in the dashboard:

![Live console](docs/screenshots/admin-console.png)

Player management with avatars:

![Players](docs/screenshots/admin-players.png)

User dashboard for players – account and avatar, town import/export,
leaderboard and friends:

![User dashboard](docs/screenshots/user-dashboard.png)

## Rewrite status

| Phase | Contents | Status |
| --- | --- | --- |
| 1 · Core | entry point (tokio+axum), configuration (config.toml), user database (SQLite WAL), protobuf messages (prost), logging (tracing), sessions | ✅ done |
| 2 · Game API | land, friends, invitations, currency, events, admin actions, gameplay/client config, users and stats, director/user platform, telemetry and tracking | ✅ done |
| 3 · Auth and proxy | connect/token, probe, identity proxy, friend visits | ✅ done |
| 4 · Dashboards | admin dashboard, user dashboard and dashboard API (askama templates, secured admin login) | ✅ done |
| 5 · Operations | backups, file cache/DLC, e-mails, metrics, logging to latest.log | ✅ done |

## Running

### Windows

Double-click **`Project-Eden.exe`** (the launcher with the chocolate
donut icon, sources in `launcher/`; `project-eden-server.exe` itself
has the donut icon too) or **`start-windows.bat`**. On
first run it builds the server (requires the Rust toolchain from
[rustup.rs](https://rustup.rs) and Visual Studio Build Tools), then
starts it right away and, once it responds, opens the dashboard at
http://localhost:4242/dashboard in your browser (the port is read
from `config.toml`, so a custom `listen_port` works too).

**The Windows Firewall rule is set up automatically:** on start the
inbound TCP rule "Project Eden (4242)" is checked and added if
missing – with one UAC prompt when not running as admin. Declining
it does not block the server; just allow the port manually then.
When the rule already exists, nothing is asked. Turn it off with
`windows_firewall = false` in `config.toml` (or `GSR_NO_FIREWALL=1`).
This also applies when running `project-eden-server.exe` directly;
as a service it is skipped. You can build the
launcher yourself with
`cargo build --release --manifest-path launcher/Cargo.toml`
(copy the result, `launcher/target/release/Project-Eden.exe`, to the
project root).

### Ubuntu / Linux

```sh
chmod +x setup-ubuntu.sh start-ubuntu.sh
./setup-ubuntu.sh   # one-time: dependencies + Rust + release build
./start-ubuntu.sh   # start the server
```

To run in the background as a systemd service (start after reboot),
`deploy/project-eden.service` is provided – installation instructions
are in the file header.

### Manually

You need the Rust toolchain (stable, edition 2024):

```sh
cargo build --release
./target/release/project-eden-server
# or for development: cargo run --release
```

On first start, `config.toml` is created with a generated
`admin_key` (for the `x-admin-key` API header) along with the
database `data/users.db` (schema compatible with the original, so an
existing database can be reused). You create the admin account for
the dashboard in the setup form when you first open `/dashboard`
(e-mail + password, see below). An example configuration is in
`config.example.toml`; selected values can be overridden with
`GSR_*` environment variables (the port also via `LISTEN_PORT`, as in
the original). The configuration path can be passed as an argument:
`cargo run --release -- my-config.toml`.

The server listens on port 4242 by default:

- `GET /` → `Hello, World!` (as in the original)
- `GET /health` → JSON with server and database status and the
  number of active sessions
- Game API under `/mh/games/...` (protoland, protocurrency,
  extraLandUpdate, friendData, event, lobby/time, protoClientConfig,
  admin/resetTimers, admin/inspectLand), `/mh/gameplayconfig`,
  `/mh/users`, `/mh/userstats`, `/mh/clienttelemetry`
- Friends and invitations under `/friends/...` and `/2/users/...`
  (and also under `/mh/games/...`, as in the original)
- `/director/api/{platform}/getDirectionByPackage|getDirectionByBundle`,
  `/user/api/{platform}/getDeviceID|validateDeviceID|getAnonUid`,
  `/tracking/api/core/logEvent`
- Auth: `GET /probe` (empty response), `GET /connect/auth`
  (anonymous/e-mail/EA account), `POST /connect/token`,
  `GET /connect/tokeninfo`
- Identity proxy under `/proxy/identity/`: `pids/{id}/personas`,
  `pids/me/personas/{id}`, `personas?displayName=…`,
  `geoagerequirements`, `progreg/code`, `links`,
  `invitations/inbound|outbound`, `invitations`,
  `friends/inviteFriend|confirmInvitation|deleteFriend`
- DLC files under `/dlc/...` (the `dlc_directory` directory); a
  missing file is downloaded into the cache only from the configured
  `dlc_upstream_url`
- `GET /metrics` → Prometheus metrics (by default only for a
  signed-in dashboard account / admin, via the `x-admin-key` header;
  `metrics_require_admin = false` restores the original's public
  behaviour)
- Admin dashboard at `/dashboard` (overview, event, users, players,
  saved towns, backups, configuration, logs, live console, security,
  audit log, bulk actions, logins, statistics) and its JSON API
  under `/dashboard/api/...`; login with e-mail and password,
  optionally with two-factor authentication (TOTP). The dashboard
  speaks Czech (default) and English and has light/dark themes
  (automatic by system by default) – the switches are in the sidebar
- User dashboard at `/userdash` (registration and login by e-mail
  with a verification code, name/e-mail change, custom avatar, town
  import/export, leaderboard, friend management, account deletion)
  in cards in the style of the admin dashboard, in Czech/English and
  light/dark themes via the same switches (cookies `dash_lang` /
  `dash_theme`), with an API under `/userdash/api/...` (the shared
  dashboard API is mounted under both prefixes, as in the original)

Game JSON configurations are read from `configs/` and directions
from `directions/` (paths can be changed in config.toml with the
`configs_directory` / `directions_directory` keys).

Logging is controlled by `RUST_LOG` (e.g. `RUST_LOG=info`); JSON
output is enabled with `GSR_LOG_FORMAT=json`. It also logs to
`latest.log` in the working directory (the dashboard reads logs
from it) with rotation at 10 MiB to `latest.log.1` … `.5`; the path
and limits are changed by `GSR_LOG_FILE` (empty = off),
`GSR_LOG_MAX_BYTES` and `GSR_LOG_KEEP`. On startup the previous
`latest.log` is moved to `.1` (the original deleted it).

The **live console** in the admin dashboard (`/dashboard/console`,
a signed-in account of any role) shows the same output in real time
over SSE (`GET /dashboard/api/console/stream`): the last 500 lines
from the in-memory ring buffer on connect, then new lines as they
appear. Lines are colored by category (the legend sits right
above the console): green = routine messages that can be
ignored, yellow = warnings, blue = friends (requests,
friendData, visits), red = errors and failures, white =
everything else (debug/trace; a dark, readable equivalent in
light mode). The server's terminal output uses the same colors
(ANSI only on a TTY, `NO_COLOR` disables them; `latest.log`
and JSON output stay uncolored). It has a level filter (errors /
warnings and errors / info and above / friends only), text
search, pause, auto-scroll and clearing the view
(in the browser only; the log file is unchanged). There is no
command input – server actions are buttons in the dashboard. A slow
client misses lines (the console tells it so); logging and the
server never wait for anyone.

## Donuts (donuts.txt)

Each player's donut balance lives in a readable file
`data/<mayhemId>/donuts.txt`, so it can easily be edited in a text
editor even while the server is running:

```ini
# Donuty hráče – uprav číslo a ulož, server si ho načte
# při dalším požadavku hry. Neměň názvy klíčů.
balance=1234
total_purchased=0
total_awarded=1234
created_at=1715911362
updated_at=1798068000000
```

Just change `balance` (and possibly `total_awarded`) and save – the
server reads the file on every game and dashboard request, no
restart needed. A synchronised protobuf `<mayhemId>.currency` is
kept next to it as in the original (compatibility/backup); the game
protocol does not change. For existing players, `donuts.txt` is
created automatically from their `.currency` file on first request.
If `donuts.txt` is invalid (e.g. a non-numeric `balance`), the
server logs a warning, uses the value from `.currency` and does not
overwrite the file – after you fix the number it is used again.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Protobuf types are generated at build time from
`proto/TappedOut.proto` using prost-build and a vendored protoc, so
nothing extra needs to be installed.

## Compatibility notes

- The SQLite schema (`UserData`, `Friends`, indexes) is identical
  to the original.
- `TappedOut.proto` uses proto2 semantics (enums do not start at
  zero, custom default values) that protobufjs tolerated; for protoc
  the file is marked proto2 and fields without a label got
  `optional` added. The wire format does not change.
- Configuration keys match the original's `config.json`, just in
  snake_case and in TOML instead of JSON.
- Error XML, protobuf payloads and even the "AcessToken" typo in
  currency and GET protoland are preserved 1:1 from the original.
- Access tokens/codes are not JWTs but
  `base64url(prefix + 16 random bytes + userId)` as in the original;
  the only JWT (HS256) is the `id_token` from `/connect/token`,
  with claims 1:1 including the 368435455 s expiry. The signing key
  is in the configuration (`jwt_secret` / `GSR_JWT_SECRET`); the
  default value is the public key from the original that the game
  client expects – changing it may break client login. Game routes
  verify `UserAccessToken` from the `nucleus_token` /
  `mh_auth_params` headers against the DB as in the original (the
  JWT is not checked there).
- The verification code from `progreg/code` is sent via the TSTO
  API (`use_tsto_api`, reqwest,
  `POST https://tsto.app/api/auth/sendCode` per the tsto.app
  documentation; the code from the response is stored and verified
  locally) or SMTP (`use_smtp`, lettre); with neither, the endpoint
  only validates, as in the original. TSTO key validity can be
  checked with the "Verify TSTO key" button in the dashboard
  (handshake), and a wipeNotice e-mail is sent on account deletion
  (`tsto_wipe_notice_enabled`). The cred is compared as text at EA
  login (the original compared number vs string strictly, so an
  SMTP code never matched).
- Geo/age values of the identity proxy are in the configuration
  (`geo_country`, `geo_min_age_with_consent`,
  `geo_min_legal_contact_age`, `geo_min_legal_reg_age`), defaulting
  to the original's hardcoded values.
- Friend visits: the original had `friendVisitTracking.js` as dead
  code (it did not even create the tables). Here the
  `FriendVisits`/`FriendActions` tables exist and tracking is wired
  into friend GET protoland and POST event; the action summary
  fills `allFriendActionsCount`.
- A missing `response_type`, an unknown `grant_type` and a missing
  Authorization header return 400 (the original crashed/did not
  respond).
- Admin routes (`/mh/games/admin/resetTimers/...` and
  `admin/inspectLand/...`) are no longer public as in the original:
  they require a dashboard session (admin or moderator – timer
  reset is a safe action) or the `x-admin-key` header.
- Deliberate fixes of original bugs: currency uses
  `starting_donuts` in GET too (the original read a non-existent
  `initialDonutAmount`), extraLandUpdate works with the freshly
  derived currency path (the original crashed on an empty
  `CurrencySavePath`), player directories are created recursively,
  and friend DELETE removes both directions without the SQL
  precedence bug. The second (unreachable) GET event route of the
  original is not ported.
- `inspectLand` converts LandMessage to JSON via prost-reflect;
  unset optional scalar fields are omitted, unlike protobufjs
  `defaults: true`.

## Dashboards and security (Phase 4)

- The templates are custom, clean askama 0.16 templates in
  `templates/` (not a pixel copy of the original's Pug); the
  original CSS, `events.json` and the user dashboard image are
  taken over under GPL-3.0 in `assets/` and embedded in the binary.
  The `/dashboard` and `/userdash` paths and the shapes of most
  JSON responses stay compatible with the original.
- Admin dashboard login is by e-mail and password. On first run
  without an account, the dashboard offers a setup form (e-mail,
  password of at least 10 characters); the setup endpoint works
  only while no account exists and creates the first admin. The
  password is stored only as an argon2id hash in the
  `AdminAccount` table in `users.db`. In the **Security** section
  (`/dashboard/security`) you can change your password and enable
  two-factor authentication (2FA): a TOTP code from an
  authenticator app (QR code or manual secret entry) and 8 one-time
  recovery codes shown only once (only their SHA-256 hashes are in
  the DB). Every account has its own password and 2FA. Login with
  2FA has a second step for the 6-digit code or a recovery code.
  Failed logins are limited by a rate limiter: after 5 failures,
  the IP and the e-mail are locked for 15 minutes. The
  `adminSession` cookie contains only a random server-side session
  token (48 h validity), is HttpOnly and SameSite=Strict; logout
  invalidates the session on the server.
- **Multiple accounts with roles**: there can be several dashboard
  accounts, each with the `admin` role (may do everything) or
  `moderator` (read-only plus safe actions: player ban/unban and
  whitelist, setting donuts, timer reset, event and event
  scheduling, creating a backup, own password and 2FA). A moderator
  must not access the configuration (not even read it), restore or
  delete backups, delete players/towns/logs, edit a player's
  identity, import a town, use bulk actions, start/stop/restart
  the server, update, or manage accounts – enforced on the server
  (API and pages return `403`; menu items are also hidden from
  moderators). An existing account from before roles becomes the
  first admin on database migration (password and 2FA keep
  working). More accounts are added by an admin in **Security →
  Dashboard accounts** via invitation: the server creates a
  one-time link `/dashboard/invite?token=…` (7 days validity, only
  the token's SHA-256 hash is in the DB, the link is shown only
  once), which the admin passes to the invitee over a secure
  channel; the invitee sets their own password on the link (the
  admin never sees it) and is signed in right away. A pending
  invitation can be renewed with a new link; an invitation does
  not overwrite an active account's password. In the same place
  the admin changes roles and removes accounts – they cannot
  change their own role/account, and the last admin cannot be
  demoted or deleted. The role is read from the database on every
  request, so promotion/demotion/removal applies immediately even
  to existing sessions. API: `GET
  /dashboard/api/security/accounts`, `POST
  .../accounts/invite|role|delete` (admin only), `POST
  /dashboard/invite/accept` (accepting an invitation).
- The `admin_key` from the configuration no longer serves for
  browser login; it remains only for API clients via the
  `x-admin-key` header (scripts, metrics), is compared in constant
  time and has full admin rights (in the audit log as actor
  `x-admin-key`, role `admin`; security settings via the key target
  the first admin account). The original `adminKey` cookie no
  longer works. Emergency reset (forgotten password and 2FA): set
  `admin_reset = true` in `config.toml` and restart the server –
  at startup **all** dashboard accounts (admins and moderators)
  are deleted and the dashboard offers first-admin setup again.
  After creating the new account, turn `admin_reset` off again,
  otherwise the accounts are deleted on every start.
- The user dashboard uses a `userToken` cookie with the player's
  `UserAccessToken` (HttpOnly, SameSite=Strict) as in the original.
  The verification code is checked at login when SMTP **or** the
  TSTO API is enabled (the original did not check the code with
  TSTO alone); sending the code reuses the identity-proxy functions
  from Phase 3. When neither is enabled, the code is neither sent
  nor checked, as in the original – for public operation, enable
  SMTP or the TSTO API.
- Dashboards send security headers: CSP (own sources only,
  no foreign framing/clickjacking; template inline scripts
  are allowed), `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`
  and a modest `Permissions-Policy`. The game API does not
  carry them, so the client cannot break. Passwords, codes
  and the TOTP secret are held in memory as `Zeroizing` and
  overwritten after use; server and launcher code forbids
  `unsafe` (`#![forbid(unsafe_code)]`).
- Cookies carry the `Secure` flag only when HTTPS is enabled
  (`https_enabled`, see the Optional HTTPS section below), so the
  dashboard also works locally over HTTP. For public operation,
  enable HTTPS (or put the server behind an HTTPS reverse proxy)
  and keep `admin_key` secret; CORS stays permissive because of
  the game client, as in the original.
- Configuration in the dashboard uses the snake_case keys of the
  TOML configuration (the original had camelCase JSON). `GET
  /dashboard/api/config/get` never returns secrets (`admin_key`,
  `jwt_secret`, `tsto_api_key`, `smtp_pass`,
  `backup_remote_password` are empty) and an update treats an empty
  secret value as "keep". Only known keys in the config file are
  changed; the running process is not reloaded, changes apply
  after a restart (the restart button starts the same binary with
  the same arguments as in the original).
- Admin dashboard language and theme: a switch in the sidebar (at
  the top on the login/setup page) selects Czech (default) or
  English (cookie `dash_lang`) and the theme automatic by system
  (`prefers-color-scheme`, default), light, or dark (cookie
  `dash_theme`; CSS variables in `assets/dashboard.css`).
  Translated are the menu, headings, buttons, main labels and
  intro texts of all admin pages including login/setup, the
  first-run guide and the main dynamic buttons in tables. Not
  translated remain API responses and error messages (shape
  compatible with the original), configuration key names, log and
  audit-log contents and some JS confirmation messages. The user
  dashboard has the same language and theme (including switches in
  the top bar).
- One-click town import from the original: in the admin dashboard
  in the **Saved towns** section, the *Import town* button for the
  selected player (in the user dashboard the same for your own
  town) – you pick a `.land` file exported from the original
  server (the Export town button there, or the
  `data/<mayhemId>/<mayhemId>.land` file). The file is verified as
  a valid protobuf `LandMessage` before saving (max 50 MiB); an
  invalid file is rejected (`400 Invalid town file`) and the
  original town stays unchanged. Before overwriting, the original
  town is backed up next to it as `<file>.bak-<unix time>` and the
  write is atomic. The player should not be in the game during
  import.
- Backups and logs: see the "Operations (Phase 5)" section below.
- Other deliberate deviations: `friends/debug/all-users` requires
  an admin (the original accepted any unverified token), deleting
  towns/accounts validates MayhemId against path traversal,
  deleting a user also deletes friendship rows in both directions,
  `event/set` returns a response only once (the original had a
  double-response bug) and `general/statistics.connectedUsers`
  counts active game sessions. `players/count` stays public as in
  the original, but returns only the active player count.

### Rate limiting and audit log

- **Rate limiting** guards against abuse and does not restrict
  normal play (limits can be changed in `config.toml`, 0 = off,
  changes apply after restart):
  - game API: `rate_limit_game_per_minute = 600` requests per
    minute from one IP,
  - sending verification codes by e-mail (`progreg/code` and
    userdash `sendCode`):
    `rate_limit_code_email_per_10_minutes = 5` per e-mail and
    `rate_limit_code_ip_per_10_minutes = 20` per IP per 10 minutes.
  When exceeded, the server returns `429` with a `Retry-After`
  header. The dashboard (including static files), DLC downloads
  and `/health` are not limited. The client IP is taken from
  `x-forwarded-for` (server behind a reverse proxy/tunnel),
  otherwise from the actual connection address.
- **Admin action audit log** in the `AdminAuditLog` table in
  `users.db`: who (account e-mail, `x-admin-key` for API clients,
  or `system`), with which role (`admin`/`moderator`/`system`;
  older records have no role), what, when and a detail without
  sensitive data (never passwords, codes, secrets or invitation
  tokens; for configuration changes only key names). Logged are
  setup/login/logout, invitations, invitation acceptance, role
  changes and account removal, password and 2FA changes,
  configuration changes, server start/stop/restart, backups
  (create/delete/restore), update check and installation, user
  actions (edit, delete, donuts, timer reset, savefile
  upload/export/delete), bulk actions (donuts, timer reset),
  player ban/unban and whitelist, log clearing, event changes and
  event scheduling (including automatic schedule on/off, actor
  `system`). The last 10,000 records are kept. Display: the
  **Audit log** section in the dashboard (`/dashboard/audit`),
  API `GET /dashboard/api/audit?limit=200` (a signed-in account of
  any role, or `x-admin-key`).

### Status page and first-run guide

- **Public status page** at `/status` (simple HTML), a
  machine-readable variant at `/status.json`, or
  `/status?format=json`. It shows the server name (`server_name`
  in `config.toml`, default `Project Eden`), online/offline state,
  connected player count, server version and uptime. It contains
  no sensitive data (no e-mails, keys or paths) and does not query
  the database, so it does not load the server. It can be disabled
  with `status_page_enabled = false` (the endpoint then returns
  404 like an unknown path); changes apply after restart. When the
  server is stopped from the dashboard (Stop), the page keeps
  responding and reports offline.
- **First-run guide** is a checklist on the admin dashboard home
  page (General): admin account created, SMTP/TSTO API configured,
  DLC folder exists and contains files, backups enabled and the
  last backup succeeded, autoupdate mode and channel. Unmet items
  have brief instructions and a link to the relevant dashboard
  section; when everything is met, the checklist hides and only a
  confirmation remains.

### Bulk actions, ban/whitelist and login overview

- **Bulk actions** in the **Bulk actions** section of the admin
  dashboard (`/dashboard/bulk`), API `POST
  /dashboard/api/bulk/donuts` and `POST
  /dashboard/api/bulk/reset-timers` (admin only, written to the
  audit log):
  - donuts: `action` = `add` / `remove` / `set`, `amount`
    (add/remove 1–1,000,000,000, set 0–1,000,000,000), `scope` =
    `all` (all players) or `selected` with `mayhemIds` (1–1000
    IDs). Written via `currency_store`, so `donuts.txt` stays the
    source of truth and `.currency` is synchronised. Removing
    below zero is clamped to 0.
  - timer reset: the same daily friend-timer reset as the
    individual button in Savefiles, for all/selected players. A
    corrupted land is not overwritten during a bulk action; it is
    reported as that player's error.
  - Every action requires confirmation (a dialog in the UI,
    `confirm: true` in the API) and the response reports
    `targeted` / `affected` / `failed` plus a per-player error
    list – a partial error (e.g. a non-existent MayhemId) does not
    stop the other players.
- **Player ban** in the Users section (Ban button, mandatory
  reason, max 500 characters; API `POST
  /dashboard/api/users/ban` `{mayhemId, banned, reason}`): a ban
  immediately ends the player's active session and game login via
  connect (`/connect/auth`, `/connect/token` and
  `/connect/tokeninfo`) returns 403 `Account banned: <reason>`
  until an admin lifts the ban (Unban). The state is in the
  `PlayerAccess` table in `users.db`; the action is logged to the
  audit log.
- **Whitelist mode**: `whitelist_enabled = false` is the default
  and login works as before. After setting it to `true` (applies
  after restart), only players an admin added to the whitelist
  (Users → "Add to whitelist", API `POST
  /dashboard/api/users/whitelist` `{mayhemId, whitelisted}`) can
  log in to the game; for others connect returns 403
  `Account is not on the whitelist`. The flag can be set in
  advance while the mode is off – the recommended procedure is to
  add players first and then enable the mode. A new anonymous
  account with the whitelist on is created but cannot log in until
  an admin adds it to the whitelist (find it in Users). A ban takes
  precedence over the whitelist.
- **Login overview** in the **Logins** section
  (`/dashboard/logins`), API `GET /dashboard/api/logins`
  (`?limit=200`, optionally `&mayhemId=...` to filter by player;
  admin only): every game login via connect auth/token – when,
  who (MayhemId, UserId, name), IP if known (`x-forwarded-for`
  behind a proxy, otherwise the connection address), method and
  result (`ok` / `banned` / `not_whitelisted`; rejections on
  `tokeninfo` are recorded too, successful `tokeninfo` is not, so
  repeated client queries do not flood the overview). No tokens
  or passwords; the last 10,000 records are kept (the
  `PlayerLogins` table).

### Event scheduling and statistics

- **Event scheduling from–to** in the **Event** section of the
  admin dashboard (`/dashboard/event`): pick an event and a
  start–end window (browser local time, optional schedule name).
  The schedule is stored in the `EventSchedule` table in
  `users.db`, so it survives restarts; the server checks windows
  every 30 s (and when the game queries lobby/time) and
  automatically enables the scheduled game time within the
  window, restoring the manually set time after it ends. An active
  schedule takes precedence over the manual setting – the manual
  time is not deleted, it just applies again after the schedule
  ends (the dashboard reports this at the manual setting). When
  schedules overlap, the one with the latest start wins. A
  schedule can be disabled/enabled and deleted; disabling or
  deleting an active schedule immediately restores the manual
  time. API (admin only): `GET|POST
  /dashboard/api/event/schedules`, `POST
  /dashboard/api/event/schedules/delete` and `POST
  /dashboard/api/event/schedules/toggle`; manual `event/set` and
  `event/get` additionally return `manualLobbyTime`,
  `activeScheduleId` and `overridden`. Creation/toggling/deletion
  and automatic on/off are written to the audit log.
- **Statistics** in the **Statistics** section of the admin
  dashboard (`/dashboard/stats?days=14` or `?days=30`): daily
  active players (distinct players with a successful game login,
  from the `PlayerLogins` table) and new accounts (account
  creation date `UserData.CreatedAt`, recorded at account
  creation) as simple server-generated SVG bar charts (no JS
  libraries), plus summaries (connected players, active players
  in the period, new accounts, total accounts). Days are in UTC.
  Older accounts without a creation date are not counted as new
  accounts and the page notes their number. The same data is
  returned by the API `GET /dashboard/api/stats?days=14|30`
  (admin only).

### Welcome donuts, daily reward and player leaderboard

- **Welcome donuts**: `welcome_donuts` in `config.toml` (default
  `0` = off, behaviour as before). With a positive value, a new
  player gets donuts once at account creation – whether via
  connect (a new anonymous/e-mail account) or via signup in the
  user dashboard – on top of `starting_donuts`. Credited via
  `currency_store` (`donuts.txt` is the source of truth,
  `.currency` is synchronised) and the grant is recorded in the
  `PlayerRewards` table in `users.db`, so the bonus is never
  doubled. Existing accounts do not get the bonus retroactively.
- **Daily reward**: `daily_reward_donuts` in `config.toml`
  (default `0` = off). With a positive value, a player gets
  donuts for the first login on a given **UTC** day – to the game
  via connect and to the user dashboard; repeated logins the same
  day (including the usual connect auth + token pair) add nothing.
  The last reward day (`YYYY-MM-DD`) is recorded in the
  `PlayerRewards` table in `users.db` (an additive table; older
  databases and the original server ignore it). A new player can
  get both welcome donuts and the daily reward on the same day.
  Crediting is best-effort: an error never blocks login or account
  creation, it is only logged. Changes to both values apply after
  restart; a negative value means off.
- **Player leaderboard** in the user dashboard (`/userdash`, API
  `GET /userdash/api/leaderboard`, signed-in only): top 50 players
  sorted by level, showing only name and level – no e-mails or
  MayhemIds. The level is read from land data (`userData.level`,
  otherwise `friendData.level`); a player without a saved land or
  without a level in it shows with a placeholder level 1. It can
  be disabled with `leaderboard_enabled = false` (the section
  hides and the API returns `enabled: false` with no data); the
  default is enabled and the change applies after restart.

### Player avatars

- A player uploads their own avatar in the user dashboard (the
  **Account** section) – a PNG, JPEG or WebP image up to 1 MB
  (the format is verified by magic bytes, not the extension), can
  delete it and sees a preview. It is stored in
  `data/<mayhemId>/avatar.<ext>`, so data backups include it
  automatically.
- The server serves the avatar at `GET /avatar/<mayhemId>` (a
  public image, 5-minute cache). A player without their own image
  gets a default SVG with the initial letter of their name, so the
  game and the dashboard never show a broken image. The avatar
  shows in the user dashboard header, in the leaderboard (there
  via `/avatar/u/<name>`, so the leaderboard still does not send
  MayhemIds), with friends and in admin player management (Players
  and Users).
- **In the game:** the client fetches avatars from the
  avatar-service address the server sends it in directions
  (`avatars.url`) and ClientConfig (`OriginAvatarsUrl`) –
  originally EA Origin (`m.avatar.dm.origin.com`), where our
  players do not exist. With avatars enabled, both addresses are
  rewritten to this server (`http://<ip>:<port>/avatar`). The
  exact path format the client requests an avatar with has not
  been verified with a real client yet; an unknown path shape
  under `/avatar/` is therefore logged (info, including the query
  – also visible in the live console) and the player ID is tried
  to be extracted from it (the longest numeric run verified
  against the database), otherwise the default image is returned.
  After the first real test with a client, the format can be tuned
  based on the log.
- It can be disabled with `avatars_enabled = false` in
  `config.toml` (or `GSR_AVATARS_ENABLED`): upload and the endpoint
  then do not work (404) and the client addresses stay at the
  original EA Origin URL. The default is enabled; the change
  applies after restart.

## Operations (Phase 5)

- **Backups (module 24):** a ZIP of the `data/` directory
  including `data/users.db` + JSON metadata
  `backup_<ISO>_<reason>.{zip,json}` in `backup_directory`, format
  and names as in the original. Automatic: the first backup 5 s
  after start (`auto-initial`), then every `backup_interval_ms`
  (default 6 h, 0 = off), rotation to the `max_backups` newest.
  Manually via the dashboard (Backups) and the API
  `/dashboard/api/backups/{list,create,delete,restore}`. Before a
  backup, a WAL checkpoint runs and `users.db-wal`/`-shm` are not
  put in the archive. The original also packed `user.db` from the
  working directory; here the database is inside `data/` (a legacy
  `user.db` in an archive is written as `data/users.db` on
  restore). Restore validates archive entries (no path traversal,
  symlinks or paths outside `data/`, limits against zip bombs),
  creates a `pre-restore` backup first, other requests wait during
  restore (maintenance lock), after swapping the data the database
  is reopened and sessions are invalidated.
  **Off-server backups (optional, off by default):** with
  `backup_remote_type = "webdav"`, after a local backup is created
  (manual, automatic or pre-update; not the internal
  `pre-restore`), a copy of `.zip` + `.json` is uploaded
  asynchronously and best-effort to WebDAV (`backup_remote_url`,
  `backup_remote_user`, `backup_remote_password` – a masked
  secret, also via `GSR_BACKUP_REMOTE_PASSWORD`,
  `backup_remote_directory` is created via MKCOL if needed). Works
  with Nextcloud/ownCloud, Synology, Hetzner Storage Box etc.;
  HTTPS is recommended (Basic auth). Upload failure neither
  deletes the local backup nor crashes the server – it is written
  to the log and audit log (`backup_remote_upload` /
  `backup_remote_upload_failed`, local failure `backup_failed`).
  SFTP is deliberately not supported: it would require a new heavy
  dependency (an SSH client) and host-key verification management;
  WebDAV via the existing reqwest covers the common cases more
  safely. With `backup_alert_email` set and SMTP enabled
  (`use_smtp`), the server sends an e-mail alert when a backup
  fails (local or upload); the default empty means do not send.
- **File cache / DLC (module 25):** JSON configurations
  (GameplayConfig, ClientConfig, directions) are read through a
  cache with LRU (max 1000 entries) and invalidation by
  mtime/size instead of the original's `fs.watch`. DLC is served
  from `dlc_directory` under `local_dlc_folder` (default `/dlc`)
  as in the original; additionally, a missing file with
  `dlc_upstream_url` set is downloaded only from that URL (512 MiB
  limit) and stored in the cache. Paths are validated against
  path traversal.
- **E-mails (module 26):** the verification code (identity
  `progreg/code` and the user dashboard) is sent by one module via
  lettre; subject and body 1:1 as in the original's nodemailer.
  SMTP details come from the configuration or from the environment
  `GSR_SMTP_HOST/PORT/USER/PASS`, `GSR_USE_SMTP` – the password
  need not be in `config.toml`. Live sending is not verified (no
  SMTP credentials available); the template and address validation
  are tested.
- **Integrity check on startup:** after startup, in the
  background (it does not block listening), the server
  verifies the database with `PRAGMA integrity_check` and
  that every town file `data/<mayhemId>/*.land` parses as a
  protobuf `LandMessage`. The result is logged to the
  console: OK in green, a corrupt town in yellow (with its
  path), a database problem in red, with a count summary.
  Nothing is deleted or auto-repaired and a finding never
  stops the server. Turn it off with
  `integrity_check_on_start = false` (or
  `GSR_INTEGRITY_CHECK_ON_START=false`).
- **In-memory town cache:** repeated town loads (GET
  protoland for your own and friends' towns, friendData,
  leaderboard, export, inspectLand) go through an in-memory
  LRU cache (default limit 64 MiB, `town_cache_mb`,
  0 = disabled, or `GSR_TOWN_CACHE_MB`). The disk stays the
  source of truth: saving a town, importing and resetting
  timers always write to disk first and only then update the
  cache, a manual edit of a town file is detected via
  mtime/size, the cache is cleared after a backup restore,
  and backups and the integrity check keep reading straight
  from disk. Metrics `town_cache_hits_total` /
  `town_cache_misses_total` / `town_cache_entries` /
  `town_cache_bytes` in `/metrics`.
- **Metrics (module 27):** `GET /metrics` in Prometheus format via
  metrics + metrics-exporter-prometheus. Names and labels as in
  the original's prom-client: `http_requests_total`,
  `http_request_duration_ms` (method/route/status, buckets
  10–2000 ms; route is the route template, not the concrete URL)
  and `connected_users`. Additionally `server_uptime_seconds`,
  `backup_last_success_timestamp_seconds`, `file_cache_entries`,
  `file_cache_hits_total`, `backup_remote_uploads_total`,
  `file_cache_misses_total`, `emails_sent_total`,
  `dlc_requests_total`. The default `nodejs_*`/`process_*`
  prom-client metrics are not ported. The endpoint is protected by
  admin authentication by default (Prometheus can send the
  `x-admin-key` header), because the labels reveal routes and
  traffic; `metrics_require_admin = false` restores the original's
  public endpoint.

## Operational notes and known limitations

- The rewrite is complete in all 5 phases (27 modules). What
  remains outside the rewrite: a **real end-to-end test with the
  game client** (connecting the game to this server, login,
  loading a town) – that has not happened yet; unit/integration
  tests and endpoint smoke tests are verified.
- For public operation, enable the optional HTTPS (see below) or
  put the server behind an HTTPS reverse proxy; keep `admin_key`
  secret and enable SMTP or the TSTO API for verification codes.
  CORS stays permissive because of the game client, as in the
  original.
- Neither SMTP nor TSTO code sending is verified live; with
  neither, the code is neither sent nor checked, as in the
  original.
- The id_token signing key has the default public value from the
  original that the client expects; changing it may break login.
- The directions JSON taken from the original may trigger GitHub
  secret-scanning warnings when pushed (a value expected by the
  game client from the public original).

## CI and releasing

- **CI** (`.github/workflows/ci.yml`): on every push to `main` and
  in pull requests, GitHub Actions runs `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` and `cargo test`,
  a self-test of the package verification, and builds + verifies
  the Ubuntu package (archive contents and a smoke test of the
  unpacked server), plus dependency security checks
  (`cargo audit`, `cargo deny` per `deny.toml`, `cargo machete`).
  Dependabot updates dependencies weekly, GitHub Actions are
  pinned to full SHAs, and the Rust version is pinned in
  `rust-toolchain.toml` (respected by CI; the Docker image uses
  the Rust from `rust:1-slim-trixie`). Clippy `pedantic` +
  `nursery` runs in CI as warn-only.
- **Release** (`.github/workflows/release.yml`): just create and
  push a version tag, e.g. `v0.1.0-alpha.15` (or create the tag in
  the GitHub UI under Releases → Draft a new release), and Actions
  compiles the Windows and Ubuntu packages itself, verifies both
  with `.github/scripts/verify_package.py` (expected files incl.
  the launcher, no entries differing only by letter case, no
  forbidden files such as `config.toml`/`data/users.db`, plus a
  smoke test of the unpacked package via `GET /health`), computes
  `SHA256SUMS.txt` and publishes a GitHub Release (tags with
  `alpha`/`beta`/`rc` as pre-releases; notes are taken from the
  version's section in `CHANGELOG.md`). Before releasing, remember
  to bump the version in `Cargo.toml` and `launcher/Cargo.toml`
  and add a section to `CHANGELOG.md`.
- **Verifying package provenance**: each release includes SBOM
  files `sbom-server.cdx.json` and `sbom-launcher.cdx.json`
  (CycloneDX dependency lists), and the packages and SBOMs carry
  a GitHub build-provenance attestation. Verify a downloaded
  package with
  `gh attestation verify <file> -R markvart68-source/Project-Eden`
  (requires the [GitHub CLI](https://cli.github.com/)); checksums
  are also in `SHA256SUMS.txt`.

## Docker

The easiest deployment (e.g. on a VPS):

```bash
mkdir -p data dlc backups
touch config.toml
chmod -R a+rwX data dlc backups config.toml   # the container runs as an unprivileged user
docker compose up -d --build
```

- The server then runs on port **4242**, the dashboard at
  `http://<server-address>:4242/dashboard`.
- You will find the **admin key** after the first start in
  `config.toml` (the `admin_key` entry) – the file is mounted from
  the host, so configuration edits survive a rebuild and
  `docker compose restart` is enough.
- Upload **DLC files** to the `dlc/` folder next to
  `docker-compose.yml`.
- **Player data** is in `data/`, **backups** in `backups/` – both
  on the host, so you do not lose them on update.
- Status: `docker compose ps` (healthcheck on `/health`), logs:
  `docker compose logs -f`.
- **Updating:** `git pull && docker compose up -d --build`.
- For public operation, enable the optional HTTPS (see below; in
  `docker-compose.yml` uncomment port 8443 and the certificate
  mount), or put an HTTPS reverse proxy (e.g. Caddy) in front of
  the server, and configure SMTP/TSTO in `config.toml`.

## Optional HTTPS

The default is HTTP only on `listen_port` (4242), because the game
client expects HTTP – that stays until you explicitly enable
HTTPS. With HTTPS enabled, a **second listener** on `https_port`
with the same routes is added and HTTP keeps running, so enabling
HTTPS does not break the game:

```toml
https_enabled = true
https_port = 8443                 # must differ from listen_port
https_cert_path = "cert.pem"      # certificate chain in PEM (fullchain.pem)
https_key_path = "key.pem"        # private key in PEM without a passphrase (privkey.pem)
```

- Use the dashboard via `https://<server>:8443/dashboard` then.
  Dashboard cookies (`adminSession`, `adminPending2fa`,
  `userToken`) carry the `Secure` flag when HTTPS is enabled, so
  the browser will not keep the login over the HTTP address – that
  is intentional.
- Obtain the certificate yourself, e.g. Let's Encrypt (certbot)
  for your domain; the server does not issue or renew certificates
  itself. Restart the server after certificate renewal. A
  self-signed certificate also works, but the browser will warn
  about it.
- A missing or invalid certificate/key with HTTPS enabled means a
  **startup error** with an understandable message – the server
  does not start at all, no silent fallback to HTTP.
- Keep the key secret and outside data backups (`data/`); paths
  can also be given via the environment `GSR_HTTPS_ENABLED`,
  `GSR_HTTPS_PORT`, `GSR_HTTPS_CERT_PATH`, `GSR_HTTPS_KEY_PATH`.
  The change applies after restart. TLS runs via rustls
  (HTTP/1.1); the autoupdater, dashboard and Docker keep working
  as before.
- In Docker, uncomment port `8443` and the certificate folder
  mount in `docker-compose.yml` and set the paths in `config.toml`
  to the mounted files. The healthcheck keeps checking HTTP
  `/health` inside the container.

## Autoupdater

After startup, the server can check whether a newer release exists
on GitHub and update itself if so. The check runs **only once
after startup** (about 15 s after boot); it is not checked
periodically while running – another check can be run manually at
any time in the admin dashboard (General → Updates → *Check for
updates*, or *Update now*).

Settings in `config.toml`:

```toml
auto_update = "check"      # "off" | "check" | "auto"
update_channel = "stable"  # "stable" | "alpha"
```

- **`check`** (default) – only warns about a new version in the
  log and dashboard. This is the default because the server should
  not restart itself without the operator's consent.
- **`auto`** – the package for the current OS is downloaded, its
  SHA256 is verified against `SHA256SUMS.txt` from the release, a
  data backup is created (`pre-update`), the binary is replaced
  (on Windows by renaming the running exe to `.old`, cleaned up at
  the next start; the donut launcher is updated too) and the
  server gracefully restarts. Config, data, DLC and backups are
  not changed by the update.
- **`off`** – nothing is checked (the manual check from the
  dashboard still works).
- The **`stable`** channel takes only stable releases, **`alpha`**
  also pre-releases (alpha/beta/rc). While only alpha versions are
  released, the `alpha` channel is needed for updates.
- Updates are always downloaded only from the official
  `markvart68-source/Project-Eden` repository, which is hardcoded
  in the code and cannot be changed in the configuration.
- The repository is **public**, so updates work without any
  GitHub token – the user configures nothing.
- In **Docker** the binary is not updated (the `auto` mode behaves
  as `check`) – updates belong in a new image:
  `git pull && docker compose up -d --build`.
- A check/install error never crashes the server; it is only
  logged and shown in the dashboard. Downloaded packages are
  unpacked into `updates/<version>/`.

## Discord Rich Presence

Optional, off by default. When the server runs on a computer where
the Discord client also runs, it can set a Rich Presence activity
in it ("Playing …" on your profile): the built-in activity text
and, as the state, the online player count and server version,
with the time since server start. It updates every 30 s and when
the player count changes. Communication goes over local Discord
IPC (unix socket `discord-ipc-0..9`, on Windows the named pipe
`\\.\pipe\discord-ipc-N`); no token or bot is needed. In Docker or
on a remote server without a Discord client, enabling it makes no
sense.

Settings in `config.toml`:

```toml
discord_presence_enabled = true
```

The Discord application and the activity text ("Hosting Project
Eden TSTO server by Avariss") are built right into the project
(hardcoded), so just enable `discord_presence_enabled = true`
(also possible via the environment
`GSR_DISCORD_PRESENCE_ENABLED`), restart the server and keep the
Discord client running on the same computer (with "Display
current activity" enabled in Discord). The old
`discord_app_id` and `discord_presence_text` keys in an older
`config.toml` are ignored and harmless.

Failure never affects server operation: Discord not running is
only logged (without repeated spam)
and the connection is retried with increasing intervals, so after
Discord starts the activity is set by itself.
