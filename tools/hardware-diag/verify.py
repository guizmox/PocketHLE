#!/usr/bin/env python3
"""Check the exact contents of the public, single-executable HARDWARE DIAG card."""
from pathlib import Path
import struct
import sys
import zipfile

CARD = "GZHD999989"
DLLS = (
    "depbadexport",
    "depcyclea",
    "depcycleb",
    "depleaf",
    "depmissing",
    "deppeer",
    "depreject",
    "deproot",
    "pageprobe",
    "ramprobe",
    "ramprobe2",
    "ramreject",
)
DATA = {
    f"{CARD}/{CARD}": struct.pack("<I", 999989),
    f"{CARD}/vfs/asset.bin": b"CARD-DATA",
    f"{CARD}/ram/badproc.bin": b"not a PE image",
}
IMAGES = {f"{CARD}/AUTORUN.EXE", *(f"{CARD}/ram/{dll}.dll" for dll in DLLS)}
EXPECTED = IMAGES.union(DATA)


def check_image(name, image, *, sd=False):
    if len(image) < 64 or image[:2] != b"MZ":
        raise ValueError(f"Missing DOS header: {name}")
    offset = struct.unpack_from("<I", image, 60)[0]
    if offset + 24 > len(image) or image[offset : offset + 4] != b"PE\0\0":
        raise ValueError(f"Invalid PE header: {name}")
    machine = struct.unpack_from("<H", image, offset + 4)[0]
    size, flags = struct.unpack_from("<HH", image, offset + 20)
    optional = offset + 24
    if size < 70 or optional + size > len(image):
        raise ValueError(f"Truncated PE optional header: {name}")
    magic = struct.unpack_from("<H", image, optional)[0]
    subsystem = struct.unpack_from("<H", image, optional + 68)[0]
    if (machine, magic, subsystem) != (0x1C2 if sd else 0x1C0, 0x10B, 9):
        raise ValueError(f"Expected ARM PE32 Windows CE image: {name}")
    if bool(flags & 0x2000) != name.endswith(".dll"):
        raise ValueError(f"EXE/DLL type mismatch: {name}")


def verify_pocketpc(path):
    return verify_sd(path, 'HardwareDiag.exe')


def verify_sd(path, executable='AUTORUN.EXE'):
    with zipfile.ZipFile(path) as archive:
        if archive.namelist() != [executable]:
            raise ValueError(f'SD package requires exactly one root {executable}')
        image = archive.read(executable)
        check_image(executable, image, sd=True)
        return image


def verify(path):
    with zipfile.ZipFile(path) as archive:
        names = archive.namelist()
        if len(names) != len(set(names)):
            raise ValueError("Duplicate archive members")
        missing = EXPECTED.difference(names)
        extra = set(names).difference(EXPECTED)
        if missing or extra:
            raise ValueError(f"Missing: {sorted(missing)}. Unexpected: {sorted(extra)}")
        # Reading all entries to EOF verifies their CRCs as well.
        contents = {name: archive.read(name) for name in names}
    for name, expected in DATA.items():
        if contents[name] != expected:
            raise ValueError(f"Invalid diagnostic fixture: {name}")
    for name in sorted(IMAGES):
        check_image(name, contents[name])
    return contents


if __name__ == "__main__":
    verify(
        Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent / "dist/HARDWARE-DIAG.zip"
    )
    print("HARDWARE DIAG verified: one ARM EXE, twelve WinCE DLLs, card data and ZIP CRCs")
