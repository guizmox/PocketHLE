"""Exercise the packaged rescue scripts with synthetic data and an isolated adb."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[2]
MARKER = "__pockethle_backup__.json"
ADB = r'''#!/usr/bin/env python3
import os, shutil, sys, tarfile
from pathlib import Path
source = Path(os.environ["TEST_SOURCE"])
assert sys.argv[1:3] == ["-s", "test-device"]
args = sys.argv[3:]
if args in (["get-state"], ["shell", "am", "force-stop", "com.pockethle.app"]):
    sys.exit(0)
if args[0] == "pull":
    if os.environ.get("TEST_FALLBACK"):
        Path(args[2]).mkdir()
        (Path(args[2]) / "partial").write_bytes(b"partial")
        sys.exit(1)
    shutil.copytree(source, args[2], symlinks=True)
elif args[:4] == ["exec-out", "run-as", "com.pockethle.app", "tar"]:
    if not args[5].startswith("/data/user/0/"):
        sys.exit(1)
    with tarfile.open(fileobj=sys.stdout.buffer, mode="w|") as archive:
        archive.add(source, arcname=".")
else:
    sys.exit(2)
'''


class BackupTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        package = ROOT / "dist/android-backup/PocketHLE-Android-ADB-Backup.zip"
        with zipfile.ZipFile(package) as archive:
            archive.extractall(self.root)
        adb = self.root / "platform-tools/adb"
        adb.parent.mkdir()
        adb.write_text(ADB.replace("/usr/bin/env python3", sys.executable))
        adb.chmod(0o755)
        self.jq_path = self.root / "jq-only"
        self.jq_path.mkdir()
        for tool in "bash cat jq zip unzip tar grep find dirname basename mktemp rm ln mkdir".split():
            (self.jq_path / tool).symlink_to(shutil.which(tool))
        self.source = self.root / "test library"
        self.source.mkdir()
        self.catalog = self.source / "library.json"
        self.catalog.write_text('{"games":[]}')
        self.output = self.root / "my backup.zip"

    def check_scripts(self, success, fallback=False, existing=False, dangling=False):
        py = [sys.executable, "backup-android-adb.py", str(self.output), "--serial", "test-device"]
        sh = ["bash", "backup-android-adb.sh", str(self.output), "test-device"]
        for command, jq_only in ((py, False), (sh, False), (sh, True)):
            with self.subTest(script=command[1], jq_only=jq_only):
                if not existing and not dangling:
                    self.output.unlink(missing_ok=True)
                env = dict(os.environ, TEST_SOURCE=str(self.source), TEST_FALLBACK="1" if fallback else "")
                # Never reach a system adb, even if a script changes PATH handling.
                if jq_only:
                    env["PATH"] = str(self.jq_path)
                env["PATH"] = str(self.root / "platform-tools") + os.pathsep + env["PATH"]
                sentinel = self.root / "unrelated"
                sentinel.mkdir(exist_ok=True)
                env["scratch"] = str(sentinel)
                result = subprocess.run(command, cwd=self.root, env=env, stdin=subprocess.DEVNULL,
                                        capture_output=True, text=True, timeout=30)
                self.assertTrue(sentinel.is_dir())
                self.assertEqual(result.returncode == 0, success, result.stdout[-400:] + result.stderr[-400:])
                self.assertEqual("Verified backup: " in result.stdout, success)
                if existing:
                    self.assertEqual(self.output.read_bytes(), b"original")
                elif success:
                    with zipfile.ZipFile(self.output) as z:
                        self.assertIsNone(z.testzip())
                        self.assertEqual(z.namelist().count(MARKER), 1)
                        self.assertEqual(json.loads(z.read(MARKER)), {"format": "PocketHLE", "version": 1})
                        self.assertNotIn("partial", z.namelist())
                        self.assertIn("Empty/", z.namelist())
                        for path in self.source.rglob("*"):
                            if path.is_file():
                                self.assertEqual(z.read(path.relative_to(self.source).as_posix()), path.read_bytes())
                    self.output.unlink()
                else:
                    self.assertFalse(self.output.exists())

    def test_backup(self):
        (self.source / "Empty").mkdir()
        for folder in ("Flash Disk", "alternate/Flash Disk"):
            path = self.source / folder
            path.mkdir(parents=True)
            (path / "slot 1.sav").write_bytes(folder.encode() + bytes(range(256)))
        for version in (0, 1, None):
            data = {"games": []}
            if version is not None:
                data["schema_version"] = version
            self.catalog.write_text(json.dumps(data))
            self.check_scripts(True, fallback=version == 1)

    def test_existing_destination(self):
        self.output.write_bytes(b"original")
        self.check_scripts(False, existing=True)

    def test_reserved_marker(self):
        (self.source / MARKER).write_text("stale")
        self.check_scripts(False)

    def test_catalogue(self):
        for bad in ('{', '{"games":{}}', '{"games":[],"schema_version":2}'):
            with self.subTest(data=bad):
                self.catalog.write_text(bad)
                self.check_scripts(False)

    def test_game_entries(self):
        game = dict(id="Test-1", display_name="Test", source_cab="test.zip", executable="app.exe")
        for games in ([game, dict(game, id="TEST-1")], [dict(game, id="..")],
                      [dict(game, executable="")], [{"id": "missing-fields"}]):
            with self.subTest(games=games):
                self.catalog.write_text(json.dumps({"games": games}))
                self.check_scripts(False)
        (self.source / "Empty").mkdir()
        self.catalog.write_text(json.dumps({"games": [game]}))
        self.check_scripts(True)

    def test_dangling_destination_is_not_followed(self):
        target = self.root / "other.zip"
        self.output.symlink_to(target)
        self.check_scripts(False, dangling=True)
        self.assertTrue(self.output.is_symlink())
        self.assertFalse(target.exists())

    def test_large_listing(self):
        (self.source / "Empty").mkdir()
        for i in range(600):
            (self.source / f"slot-{i:04}-long-saved-game-file-name.bin").touch()
        self.check_scripts(True)


if __name__ == "__main__":
    unittest.main()
