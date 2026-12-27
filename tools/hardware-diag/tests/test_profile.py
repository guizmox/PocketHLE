"""SD boot, input, and report contract. Uses tests/requirements.txt."""
from pathlib import Path
import json
import sys
import tempfile
import unittest
import zipfile

from arm_guest import Guest, ROOT, UC_ARM_REG_R0, UC_ARM_REG_PC, UC_ARM_REG_LR
sys.path.insert(0, str(ROOT))
from compare import compare, read_case, read_report
from verify import verify_sd


class Card(Guest):
    def __init__(self):
        table = ROOT.parents[1] / "crates/pocket-winceapi/data/coredll-ordinals.json"
        super().__init__(ROOT / "build/sd/AUTORUN.EXE", json.loads(table.read_text())["ordinals"])

    def hook(self, u, address, size, data):
        name = self.apis.get(address)
        if name == "ExtTextOutW":
            n = self.arg(6)
            self.text.append(bytes(u.mem_read(self.arg(5), 2*n)).decode("utf-16le"))
        elif name not in ("CreateMutexW", "RegisterWindowMessageW", "GetModuleHandleW"):
            return super().hook(u, address, size, data)
        u.reg_write(UC_ARM_REG_R0, 1)
        u.reg_write(UC_ARM_REG_PC, u.reg_read(UC_ARM_REG_LR))


class ProfileTests(unittest.TestCase):
    def test_sd_entry(self):
        image = verify_sd(ROOT / "dist/HARDWARE-DIAG-SD.zip")
        self.assertEqual(image, (ROOT / "build/sd/AUTORUN.EXE").read_bytes())
        for thumb in (0, 1):
            with self.subTest(thumb=thumb):
                guest = Card()
                self.assertEqual([d.dll.lower() for d in guest.pe.DIRECTORY_ENTRY_IMPORT],
                                 [b"coredll.dll"])
                self.assertTrue(all(i.ordinal for i in guest.pe.DIRECTORY_ENTRY_IMPORT[0].imports))
                guest.messages = [27]
                guest.pe.OPTIONAL_HEADER.AddressOfEntryPoint |= thumb
                guest.run()
                self.assertEqual(guest.exit, 0)
                self.assertIn("Run performance benchmark", guest.text)
                self.assertFalse(guest.files)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "GIZBENCH.TXT"

    def test_sd_rejects_packaged_subdirectory(self):
        with zipfile.ZipFile(self.path, "w") as archive:
            archive.writestr("game/AUTORUN.EXE", b"")
        with self.assertRaises(ValueError):
            verify_sd(self.path)

    def report(self, *, speed=1, build="abc", fail=False, wrong=False, lite=False):
        lines = ["GIZBENCH 1", "BUILD "+build, "PACKAGE SD", "GLES "+("CL" if lite else "CM")]
        if lite:
            lines.append("SKIP float_vertices")
        for i in range(79 if lite else 80):
            name = "float_vertices" if i == 79 else f"test_{i}"
            values = [speed*n for n in (10, 4, 8, 6, 12)]
            samples = " ".join(f"{n} 1000000" for n in values)
            lines.append(f"CASE {name} tri/s 1 {samples} {4*speed} {8*speed} {12*speed} "
                         + ("1" if wrong else "1000"))
        lines.append(("FAIL " if fail else "END ") + ("79" if lite else "80"))
        data = ("\r\n".join(lines)+"\r\n").encode()
        check = 2166136261
        for value in data:
            check = ((check ^ value) * 16777619) & 0xffffffff
        self.path.write_bytes(data + f"CHECK {check}\r\n".encode())
        return read_report(self.path)

    def test_comparison(self):
        rows = compare(self.report(), self.report(speed=2, lite=True))
        self.assertEqual(rows[0][4], "+100.00")
        self.assertEqual(rows[0][7], "variable")
        self.assertEqual(rows[-1][7], "unsupported")

    def test_duration_and_missing_sample(self):
        for sample in ("1 0", "1 50000", "1"):
            with self.subTest(sample=sample), self.assertRaises(ValueError):
                read_case(("CASE probe KiB/s 1 "+sample+" 1 1000000"*4+" 1 1 1 0").split())

    def test_invalid_reports(self):
        with self.assertRaisesRegex(ValueError, "revision"):
            compare(self.report(), self.report(build="other"))
        with self.assertRaisesRegex(ValueError, "spread"):
            self.report(wrong=True)
        with self.assertRaisesRegex(ValueError, "failed"):
            self.report(fail=True)
        self.report()
        self.path.write_bytes(self.path.read_bytes()[:-1])
        with self.assertRaisesRegex(ValueError, "damaged"):
            read_report(self.path)


if __name__ == "__main__":
    unittest.main()
