#!/usr/bin/env python3
"""Check the final APK's ABI and exact contents of shared assets and notices."""
from collections import Counter
from pathlib import Path
import argparse
import re
import subprocess
from zipfile import BadZipFile, ZipFile

ROOT = Path(__file__).resolve().parents[1]
BRIDGE = "lib/arm64-v8a/libpockethle_jni.so"
SHADERS = (
    "reconstruction.vert",
    "libretro.vert",
    "reconstruction.frag",
    "smaa/SMAA.glsl",
    "smaa/AreaTex.bin",
    "smaa/SearchTex.bin",
    "smaa/edges.frag",
    "smaa/weights.frag",
    "smaa/blend.frag",
    "smaa/LICENSE.txt",
)
INPUTS = (
    "controller-flat.png",
    "keyboard-flat.png",
    "controller-layout.json",
    "keyboard-layout.json",
    "deck-input-defaults.json",
)
NOTICES = ("FFmpeg-LGPL.txt", "FFmpeg.txt", "xBRZ-LICENSE.txt", "xBRZ.txt")


def required_assets(root):
    shared = root / "frontends/shared-assets/shaders"
    notices = root / "frontends/pocket-android/app/src/main/assets/licenses"
    for name in SHADERS:
        yield "assets/shaders/" + name, shared / name
    for path in sorted((shared.parent / "essentials").glob("*.glsl*")):
        yield "assets/essentials/" + path.name, path
    for name in INPUTS:
        yield "assets/" + name, root / "frontends/pocket-desktop/assets/input" / name
    for name in NOTICES:
        yield "assets/licenses/" + name, notices / name


def verify(apk_path, root=ROOT):
    with ZipFile(apk_path) as apk:
        counts = Counter(apk.namelist())
        if counts[BRIDGE] != 1 or apk.getinfo(BRIDGE).file_size == 0:
            raise ValueError(f"Expected one nonempty {BRIDGE}")
        for name in counts:
            if name.startswith("lib/") and name.endswith(".so"):
                if name.rsplit("/", 1)[0] != "lib/arm64-v8a" or counts[name] != 1:
                    raise ValueError(f"Unexpected or duplicate native library: {name}")
        for asset, path in required_assets(root):
            if counts[asset] != 1:
                raise ValueError(f"Expected one {asset}, got {counts[asset]}")
            expected = path.read_bytes()
            if not expected or apk.read(asset) != expected:
                raise ValueError(f"Missing content or byte mismatch: {asset}")


def release_version(badging):
    """Use the packaged manifest as the source for the distributed APK filename."""
    package = next((line for line in badging.splitlines() if line.startswith("package: ")), "")
    fields = dict(re.findall(r"(\w+)='([^']*)'", package))
    if fields.get("name") != "com.pockethle.app":
        raise ValueError("Unexpected Android application ID")
    if not re.fullmatch(r"[1-9][0-9]*", fields.get("versionCode", "")):
        raise ValueError("Invalid Android version code")
    version = fields.get("versionName", "")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[\w.-]+)?(?:\+[\w.-]+)?", version, re.ASCII):
        raise ValueError("Invalid Android release version")
    return version


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk")
    parser.add_argument("--aapt", help="Verify manifest identity and print the packaged version")
    args = parser.parse_args()
    try:
        verify(args.apk)
        if args.aapt:
            print(
                release_version(
                    subprocess.check_output([args.aapt, "dump", "badging", args.apk], text=True)
                )
            )
        else:
            print("Verified arm64-v8a bridge, shared shaders, textures, input layouts and notices.")
    except (OSError, ValueError, BadZipFile, subprocess.CalledProcessError) as exc:
        raise SystemExit(f"APK validation failed: {exc}")
