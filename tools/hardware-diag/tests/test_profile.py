"""SD boot, input, and report contract. Uses tests/requirements.txt."""
from pathlib import Path
import json
import sys
import tempfile
import unittest
import zipfile

from arm_guest import Guest, ROOT, UC_ARM_REG_R0, UC_ARM_REG_PC, UC_ARM_REG_LR
sys.path.insert(0, str(ROOT))
from compare import DRIVER_PROBES, Case, check_pocketpc, compare, read_case, read_report
from verify import verify_pocketpc, verify_sd


class Card(Guest):
    def __init__(self, path="sd/AUTORUN.EXE"):
        table = ROOT.parents[1] / "crates/pocket-winceapi/data/coredll-ordinals.json"
        super().__init__(ROOT / "build" / path, json.loads(table.read_text())["ordinals"])

    def hook(self, u, address, size, data):
        name = self.apis.get(address)
        result = 1
        if name == "GetSystemMetrics":
            result = (480, 640)[self.arg(0)]
        elif name == "ExtTextOutW":
            n = self.arg(6)
            self.text.append(bytes(u.mem_read(self.arg(5), 2*n)).decode("utf-16le"))
        elif name not in ("CreateMutexW", "RegisterWindowMessageW", "GetModuleHandleW"):
            return super().hook(u, address, size, data)
        u.reg_write(UC_ARM_REG_R0, result)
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

    def test_pocketpc_launch(self):
        image = verify_pocketpc(ROOT / "dist/HARDWARE-DIAG-PocketPC.zip")
        self.assertEqual(image, (ROOT / "build/pocketpc/HardwareDiag.exe").read_bytes())
        for thumb in (0, 1):
            guest = Card("pocketpc/HardwareDiag.exe")
            self.assertEqual(guest.pe.OPTIONAL_HEADER.MajorSubsystemVersion, 5)
            self.assertIn("GetModuleFileNameW", guest.apis.values())
            self.assertNotIn("RegisterWindowMessageW", guest.apis.values())
            guest.messages = [27]
            guest.pe.OPTIONAL_HEADER.AddressOfEntryPoint |= thumb
            guest.run()
            self.assertEqual(guest.exit, 0)
            self.assertTrue(any("Tap to start" in line for line in guest.text))
            self.assertFalse(guest.files)

    def test_pocketpc_dimensions_and_work(self):
        for x, y in ((320, 240), (240, 320)):
            info = dict(GLES="CM", TEXTURE_UNITS="2", SURFACE_WIDTH=str(x), SURFACE_HEIGHT=str(y),
                        QVGA_WIDTH=str(x), QVGA_HEIGHT=str(y), VGA="unavailable")
            self.assertEqual(check_pocketpc(info, {}), 0)
            info.pop("VGA")
            info.update(SURFACE_WIDTH=str(x*2), SURFACE_HEIGHT=str(y*2),
                        VGA_WIDTH=str(x*2), VGA_HEIGHT=str(y*2))
            base = {f"geometry_{i}": Case("tri/s", 1024, 1, 0) for i in range(24)}
            base["fill_solid"] = Case("Kipixel/s", 9600, 1, 0)
            base.update({name: Case("frame/s", 8, 1, 0) for name in DRIVER_PROBES})
            cases = {**base, **{"vga_"+k: v for k, v in base.items()}}
            with self.assertRaisesRegex(ValueError, "inconsistent VGA"):
                check_pocketpc(info, cases)
            cases["vga_fill_solid"] = Case("Kipixel/s", 38400, 1, 0)
            self.assertEqual(check_pocketpc(info, cases), 38)
            cases["vga_swap_16"] = Case("frame/s", 32, 1, 0)
            with self.assertRaisesRegex(ValueError, "inconsistent VGA"):
                check_pocketpc(info, cases)
            cases["vga_swap_16"] = base["swap_16"]
            del cases["vga_geometry_1"]
            with self.assertRaisesRegex(ValueError, "incomplete VGA"):
                check_pocketpc(info, cases)
            info.update(SURFACE_WIDTH=str(x), SURFACE_HEIGHT=str(y))
            with self.assertRaisesRegex(ValueError, "does not fit"):
                check_pocketpc(info, cases)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "GIZBENCH.TXT"

    def test_sd_rejects_packaged_subdirectory(self):
        with zipfile.ZipFile(self.path, "w") as archive:
            archive.writestr("game/AUTORUN.EXE", b"")
        with self.assertRaises(ValueError):
            verify_sd(self.path)

    def report(self, *, speed=1, build="abc", fail=False, wrong=False, lite=False,
               units=2, omit=None, force_dual=False):
        lines = ["GIZBENCH 1", "BUILD "+build, "PACKAGE SD", "GLES "+("CL" if lite else "CM"),
                 f"TEXTURE_UNITS {units}"]
        names = [f"test_{i}" for i in range(79)]
        if lite:
            lines.append("SKIP float_vertices")
        else:
            names.append("float_vertices")
        names.extend(n for n in DRIVER_PROBES if n != omit and
                     (n != "texture_dual" or units > 1 or force_dual))
        for name in names:
            unit, work = ("frame/s", 8) if name in DRIVER_PROBES else ("tri/s", 1)
            samples = " ".join(f"{speed*n} 1000000" for n in (10, 4, 8, 6, 12))
            rate = speed * work
            lines.append(f"CASE {name} {unit} {work} {samples} {4*rate} {8*rate} {12*rate} "
                         + ("1" if wrong else "1000"))
        lines.append(("FAIL " if fail else "END ") + str(len(names)))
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
        self.assertEqual(dict((r[0], r[7]) for r in rows)["float_vertices"], "unsupported")

    def test_driver_workloads(self):
        for name in ("texture_single", "texture_dual", "state_matrix", "clear_both", "swap_8"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, name):
                self.report(omit=name)
        with self.assertRaisesRegex(ValueError, "single unit"):
            self.report(units=1, force_dual=True)
        with self.assertRaisesRegex(ValueError, "unit count"):
            self.report(units=0)
        rows = compare(self.report(), self.report(lite=True, units=1))
        self.assertEqual({r[0] for r in rows if r[7] == "unsupported"},
                         {"float_vertices", "texture_dual"})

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
