#!/usr/bin/env python3
"""Ověření release balíčku Project Eden (obsah archivu + smoke test).

Použití:
    python verify_package.py <archiv> --platform ubuntu|windows [--smoke] [--port N]

Kontroluje:
  * archiv obsahuje všechny očekávané soubory (server, na Windows i
    launcher Project-Eden.exe, start skripty, configs/, directions/,
    dlc/README.txt, data/README.txt, config.example.toml, README.md,
    CHANGELOG.md, LICENSE; na Ubuntu i deploy/project-eden.service),
  * žádné dvě položky se neliší jen velikostí písmen (na Windows by se
    při rozbalení přepsaly – přesně bug z alpha.9, kdy launcher
    Project-Eden.exe přepsal server project-eden.exe),
  * archiv neobsahuje zakázané soubory (config.toml s admin klíčem,
    data/users.db, latest.log, *.old).

Se --smoke archiv rozbalí do čistého dočasného adresáře, spustí server
binárku přímo z rozbaleného balíčku na zadaném portu, počká na
GET /health, ověří vytvoření config.toml, data/ a dlc/ a server
korektně ukončí. Autoupdater i Windows firewall setup jsou pro test
vypnuté přes env (GSR_AUTO_UPDATE=off, GSR_NO_FIREWALL=1), launcher se
nespouští, takže se neotevře prohlížeč.

Návratový kód 0 = v pořádku, 1 = ověření selhalo.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request
import zipfile
from pathlib import Path

EXPECTED_COMMON = [
    "configs/ClientConfig.json",
    "configs/GameplayConfig.json",
    "directions/com.ea.game.simpsons4_row.json",
    "dlc/README.txt",
    "data/README.txt",
    "config.example.toml",
    "README.md",
    "CHANGELOG.md",
    "LICENSE",
]

EXPECTED = {
    "ubuntu": [
        "project-eden-server",
        "start-ubuntu.sh",
        "setup-ubuntu.sh",
        "deploy/project-eden.service",
        *EXPECTED_COMMON,
    ],
    "windows": [
        "project-eden-server.exe",
        "Project-Eden.exe",
        "start-windows.bat",
        *EXPECTED_COMMON,
    ],
}

SERVER_BINARY = {
    "ubuntu": "project-eden-server",
    "windows": "project-eden-server.exe",
}


def normalize(name: str) -> str:
    """Sjednotí cestu položky archivu: lomítka, bez './' a koncového '/'."""
    name = name.replace("\\", "/")
    while name.startswith("./"):
        name = name[2:]
    return name.rstrip("/")


def list_archive(archive: Path) -> list[str]:
    """Vrátí normalizované cesty souborů v archivu (bez adresářů)."""
    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as zf:
            return [normalize(i.filename) for i in zf.infolist() if not i.is_dir()]
    if tarfile.is_tarfile(archive):
        with tarfile.open(archive) as tf:
            return [normalize(m.name) for m in tf.getmembers() if m.isfile()]
    raise ValueError(f"neznámý formát archivu: {archive}")


def extract_archive(archive: Path, dest: Path) -> None:
    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as zf:
            zf.extractall(dest)
    else:
        with tarfile.open(archive) as tf:
            # filter="data" odmítne absolutní cesty a .. mimo dest.
            tf.extractall(dest, filter="data")


def is_forbidden(path: str) -> bool:
    base = path.rsplit("/", 1)[-1]
    return (
        base == "config.toml"  # obsahuje admin klíč, do balíčku nepatří
        or path == "data/users.db"
        or base == "latest.log"
        or base.lower().endswith(".old")
    )


def verify_contents(archive: Path, platform: str) -> list[str]:
    """Vypíše obsah archivu a vrátí seznam chyb (prázdný = v pořádku)."""
    entries = list_archive(archive)
    print(f"Obsah archivu {archive.name} ({len(entries)} souborů):")
    for entry in sorted(entries):
        print(f"  {entry}")

    errors: list[str] = []

    present = set(entries)
    for expected in EXPECTED[platform]:
        if expected not in present:
            errors.append(f"chybí očekávaný soubor: {expected}")

    # Case-insensitive duplicita: na Windows (a macOS) by se takové
    # položky při rozbalení navzájem přepsaly.
    by_lower: dict[str, list[str]] = {}
    for entry in entries:
        by_lower.setdefault(entry.lower(), []).append(entry)
    for lowered, variants in sorted(by_lower.items()):
        if len(variants) > 1:
            errors.append(
                "položky lišící se jen velikostí písmen "
                f"(na Windows se přepíšou): {', '.join(sorted(variants))}"
            )

    for entry in sorted(entries):
        if is_forbidden(entry):
            errors.append(f"zakázaný soubor v balíčku: {entry}")

    return errors


def smoke_test(archive: Path, platform: str, port: int) -> list[str]:
    """Rozbalí balíček do čistého adresáře a ověří start serveru."""
    errors: list[str] = []
    workdir = Path(tempfile.mkdtemp(prefix="project-eden-smoke-"))
    proc: subprocess.Popen | None = None
    log_path = workdir / "smoke-server.log"
    try:
        extract_archive(archive, workdir)
        binary = workdir / SERVER_BINARY[platform]
        if not binary.is_file():
            return [f"smoke: v rozbaleném balíčku chybí {SERVER_BINARY[platform]}"]
        if platform == "ubuntu":
            binary.chmod(binary.stat().st_mode | 0o111)

        env = {
            **os.environ,
            "LISTEN_PORT": str(port),
            # Test nesmí nic stahovat ani sahat na firewall/prohlížeč.
            "GSR_AUTO_UPDATE": "off",
            "GSR_NO_FIREWALL": "1",
            "GSR_NO_BROWSER": "1",
        }
        print(f"Smoke test: spouštím {binary.name} na portu {port} …")
        with log_path.open("wb") as log:
            proc = subprocess.Popen(
                [str(binary)],
                cwd=workdir,
                env=env,
                stdout=log,
                stderr=subprocess.STDOUT,
            )

        health = None
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                errors.append(
                    f"smoke: server skončil předčasně (exit code {proc.returncode})"
                )
                break
            try:
                with urllib.request.urlopen(
                    f"http://127.0.0.1:{port}/health", timeout=2
                ) as response:
                    health = response.read().decode("utf-8", "replace")
                break
            except OSError:
                time.sleep(0.5)
        else:
            errors.append("smoke: /health neodpověděl do 60 s")

        if health is not None:
            print(f"Smoke test: GET /health -> {health.strip()}")
            try:
                parsed = json.loads(health)
                if not isinstance(parsed, dict) or not parsed:
                    errors.append("smoke: /health nevrátil neprázdný JSON objekt")
            except json.JSONDecodeError:
                errors.append("smoke: /health nevrátil platný JSON")

        for name in ("config.toml", "data", "dlc"):
            if not (workdir / name).exists():
                errors.append(f"smoke: po prvním startu chybí {name}")
    finally:
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=10)
        if errors and log_path.is_file():
            tail = log_path.read_text("utf-8", "replace").splitlines()[-30:]
            print("Poslední řádky logu serveru:")
            for line in tail:
                print(f"  {line}")
        shutil.rmtree(workdir, ignore_errors=True)
    return errors


def self_test() -> int:
    """Syntetické archivy: ověří, že kontrola obsahu chytí známé chyby.

    Levné (bez buildu), běží v CI při každém pushi – hlavně regresní
    test na alpha.9 bug, kdy se launcher a server lišily jen velikostí
    písmen a na Windows se přepsaly.
    """
    failures = 0

    def check(label: str, entries: list[str], platform: str, expect_ok: bool) -> None:
        nonlocal failures
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "balicek.zip"
            with zipfile.ZipFile(archive, "w") as zf:
                for entry in entries:
                    zf.writestr(entry, b"x")
            errors = verify_contents(archive, platform)
        ok = not errors
        status = "OK" if ok == expect_ok else "SELHALO"
        if ok != expect_ok:
            failures += 1
        print(f"self-test {label}: {status} (chyby: {errors or 'žádné'})")

    windows = EXPECTED["windows"]
    check("kompletní Windows balíček", windows, "windows", True)
    check(
        "alpha.9 bug: Project-Eden.exe + project-eden.exe",
        [*windows, "project-eden.exe"],
        "windows",
        False,
    )
    check(
        "chybějící launcher",
        [e for e in windows if e != "Project-Eden.exe"],
        "windows",
        False,
    )
    check("config.toml v balíčku", [*windows, "config.toml"], "windows", False)
    check("data/users.db v balíčku", [*windows, "data/users.db"], "windows", False)
    check("*.old v balíčku", [*windows, "project-eden-server.exe.old"], "windows", False)
    check("kompletní Ubuntu balíček", EXPECTED["ubuntu"], "ubuntu", True)
    check(
        "chybějící data/README.txt",
        [e for e in EXPECTED["ubuntu"] if e != "data/README.txt"],
        "ubuntu",
        False,
    )

    if failures:
        print(f"::error::self-test ověření balíčku selhal ({failures} případů).")
        return 1
    print("Self-test ověření balíčku OK.")
    return 0


def main() -> int:
    # Windows konzole (cp1252) neumí české znaky v hláškách.
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, nargs="?")
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--platform", choices=sorted(EXPECTED))
    parser.add_argument("--smoke", action="store_true", help="i spustit server")
    parser.add_argument("--port", type=int, default=14242)
    args = parser.parse_args()

    if args.self_test:
        return self_test()
    if args.archive is None or args.platform is None:
        parser.error("archiv a --platform jsou povinné (nebo použij --self-test)")
    if not args.archive.is_file():
        print(f"::error::archiv neexistuje: {args.archive}")
        return 1

    try:
        errors = verify_contents(args.archive, args.platform)
    except (ValueError, tarfile.TarError, zipfile.BadZipFile) as exc:
        print(f"::error::archiv nelze přečíst: {exc}")
        return 1

    if not errors and args.smoke:
        errors = smoke_test(args.archive, args.platform, args.port)

    if errors:
        for error in errors:
            print(f"::error::{error}")
        print(f"Ověření balíčku {args.archive.name} SELHALO ({len(errors)} chyb).")
        return 1
    print(f"Ověření balíčku {args.archive.name} OK.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
