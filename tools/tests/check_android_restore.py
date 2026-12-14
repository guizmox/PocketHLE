"""Generate real ADB helper exports from synthetic data, then restore them in Rust."""
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
import zlib

from test_android_backup import ADB, MARKER, ROOT

sys.path.insert(0, str(ROOT / "tools"))
from cargo_checks import checked_count


def make_library(source):
    games = []
    for game_id, flash in (("GZGA200999", "flash"), ("GZGA700999", "games/GZGA700999/saves/flash")):
        game = dict(id=game_id, display_name=game_id, source_cab="fixture.zip",
                    platform="gizmondo", executable=r"extracted\game.exe")
        games.append(game)
        folder = source / "games" / game_id
        (folder / "extracted").mkdir(parents=True)
        (folder / "extracted/game.exe").write_bytes(b"synthetic fixture")
        (folder / "game.json").write_text(json.dumps(game), encoding="utf-8")
        (source / flash / "empty").mkdir(parents=True)
        (source / flash / "slot 1.sav").write_bytes(game_id.encode())
    (source / "library.json").write_text(json.dumps(dict(games=games, schema_version=0)), encoding="utf-8")
    payload = b"legacy\x00save"
    envelope = b"PHSAVE01" + struct.pack("<IQ", 1, len(payload)) + payload + struct.pack("<I", zlib.crc32(payload))
    (source / "games/GZGA700999/saves/save.dat").write_bytes(envelope)


def export_archives(work):
    source = work / "test library"
    make_library(source)
    devices = work / "platform-tools"
    devices.mkdir()
    env = dict(os.environ, TEST_SOURCE=str(source), TEST_FALLBACK="")
    # Isolate test runs even on development machines with the Android SDK installed.
    paths = [path for path in os.get_exec_path() if path and not shutil.which("adb", path=path)]
    env["PATH"] = os.pathsep.join([str(devices), *paths])
    if os.name == "nt":
        # The direct pull path needs no Android SDK or connected device.
        (devices / "device.py").write_text(ADB, encoding="utf-8")
        env["FIXTURE_PYTHON"] = sys.executable
        (devices / "adb.cmd").write_text(
            '@echo off\n"%FIXTURE_PYTHON%" "%~dp0device.py" %*\nexit /b %errorlevel%\n',
            encoding="ascii")
        commands = {"windows": ["powershell.exe", "-NoProfile", "-NonInteractive",
                                "-ExecutionPolicy", "Bypass", "-File", "backup-android-adb.ps1"]}
    else:
        adb = devices / "adb"
        adb.write_text(ADB.replace("/usr/bin/env python3", sys.executable), encoding="utf-8")
        adb.chmod(0o755)
        commands = {"python": [sys.executable, "backup-android-adb.py"],
                    "bash": ["bash", "backup-android-adb.sh"]}
    for producer, command in commands.items():
        script = command[-1]
        shutil.copyfile(ROOT / "tools" / script, work / script)
        output = work / f"{producer}.zip"
        command.append(str(output))
        if producer == "python":
            command.append("--serial")
        command.append("test-device")
        env["TEST_FALLBACK"] = "1" if producer == "bash" else ""
        subprocess.run(command, cwd=work, env=env, stdin=subprocess.DEVNULL, check=True, timeout=60)
        with zipfile.ZipFile(output) as archive:
            names = archive.namelist()
            if len(set(names)) != len(names) or MARKER not in names or archive.testzip():
                raise RuntimeError(f"Invalid export from {producer}")
            for item in source.rglob("*"):
                name = item.relative_to(source).as_posix()
                if item.is_file() and archive.read(name) != item.read_bytes():
                    raise RuntimeError(f"Changed file in {producer}: {name}")
                if item.is_dir() and name + "/" not in names:
                    raise RuntimeError(f"Missing directory in {producer}: {name}")

        # A readable ZIP with valid CRCs can still contain an invalid catalogue.
        with zipfile.ZipFile(output) as archive, zipfile.ZipFile(work / f"{producer}-bad.zip", "w") as bad:
            for member in archive.infolist():
                data = archive.read(member)
                if member.filename == "library.json":
                    value = json.loads(data)
                    value["games"][1]["id"] = value["games"][0]["id"].lower()
                    data = json.dumps(value).encode()
                bad.writestr(member.filename, data)


def main():
    with tempfile.TemporaryDirectory(prefix="PocketHLE restore ") as tmp:
        work = Path(tmp)
        export_archives(work)
        log = work / "restore.log"
        command = ["cargo", "test", "--release", "--locked", "-p", "pocket-library",
                   "--test", "android_restore", "--", "--ignored", "--color=never"]
        with log.open("w", encoding="utf-8") as stream:
            result = subprocess.run(command, cwd=ROOT, env=dict(os.environ, POCKETHLE_ADB_FIXTURES=tmp),
                                    stdout=stream)
        print(log.read_text(encoding="utf-8", errors="replace"))
        result.check_returncode()
        checked_count(log, 1)


if __name__ == "__main__":
    main()
