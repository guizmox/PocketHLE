"""Public diagnostic archive regressions, using the repository's synthetic card."""

import os
from pathlib import Path
import sys
import tempfile
import unittest
import warnings
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from build import publish_card
from verify import CARD, verify


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.card = self.root / CARD
        self.archive = self.root / "diagnostic.zip"
        self.original = (ROOT / "dist/HARDWARE-DIAG.zip").read_bytes()
        self.archive.write_bytes(self.original)
        for name, data in verify(self.archive).items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)

    def test_unchanged_payload_keeps_original_archive(self):
        publish_card(self.card, self.archive)
        self.assertEqual(self.archive.read_bytes(), self.original)

    def test_fresh_archives_ignore_source_timestamps(self):
        first = self.root / "one.zip"
        second = self.root / "two.zip"
        publish_card(self.card, first)
        os.utime(self.card / "AUTORUN.EXE", (1000000000, 1000000000))
        publish_card(self.card, second)
        self.assertEqual(first.read_bytes(), second.read_bytes())

    def test_missing_dll_preserves_last_good_copy(self):
        (self.card / "ram/ramprobe.dll").unlink()
        with self.assertRaisesRegex(ValueError, "ramprobe.dll"):
            publish_card(self.card, self.archive)
        self.assertEqual(self.archive.read_bytes(), self.original)

    def test_unexpected_and_duplicate_members(self):
        for name in ("extra.exe", "ram/stray.dll", "autorun.exe", "AUTORUN.EXE"):
            with self.subTest(name=name):
                self.archive.write_bytes(self.original)
                with zipfile.ZipFile(self.archive, "a") as archive, warnings.catch_warnings():
                    warnings.filterwarnings("ignore", "Duplicate name:", UserWarning)
                    archive.writestr(f"{CARD}/{name}", b"extra")
                with self.assertRaises(ValueError):
                    verify(self.archive)

    def test_damaged_headers_and_wrong_image_kind(self):
        target = self.card / "ram/ramprobe.dll"
        for data in (b"MZ", target.read_bytes()[:100], (self.card / "AUTORUN.EXE").read_bytes()):
            with self.subTest(length=len(data)):
                target.write_bytes(data)
                with self.assertRaises(ValueError):
                    publish_card(self.card, self.archive)
                self.assertEqual(self.archive.read_bytes(), self.original)

    def test_rebuild_repairs_unreadable_zip(self):
        self.archive.write_bytes(b"partial")
        publish_card(self.card, self.archive)
        self.assertEqual(len(verify(self.archive)), 16)


if __name__ == "__main__":
    unittest.main()
