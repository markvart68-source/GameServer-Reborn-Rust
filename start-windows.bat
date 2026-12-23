@echo off
rem Spoustec GameServer-Reborn (Rust) pro Windows.
rem Staci dvojklik. Pri prvnim spusteni se server sestavi (vyzaduje Rust
rem toolchain z https://rustup.rs a Visual Studio Build Tools).
setlocal
cd /d "%~dp0"

if not defined LISTEN_PORT set LISTEN_PORT=4242

set "BIN="
if exist "gameserver-reborn.exe" set "BIN=gameserver-reborn.exe"
if not defined BIN if exist "target\release\gameserver-reborn.exe" set "BIN=target\release\gameserver-reborn.exe"

if not defined BIN (
    where cargo >nul 2>nul
    if errorlevel 1 (
        echo Chybi Rust toolchain ^(cargo^).
        echo Nainstaluj ho z https://rustup.rs a pak skript spust znovu.
        pause
        exit /b 1
    )
    echo Sestavuji release verzi ^(prvni build muze chvili trvat^)...
    cargo build --release
    if errorlevel 1 (
        echo Build selhal.
        pause
        exit /b 1
    )
    set "BIN=target\release\gameserver-reborn.exe"
)

echo Spoustim GameServer-Reborn...
echo Dashboard: http://localhost:%LISTEN_PORT%/dashboard
echo Admin klic najdes po prvnim startu v config.toml ^(admin_key^).
echo Ukonceni: Ctrl+C
"%BIN%" %*

echo.
echo Server skoncil.
pause
endlocal
