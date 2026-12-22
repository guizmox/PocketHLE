"""Offline regression checks for Android native inputs and packaged resources."""

import os
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
import warnings
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
APK = runpy.run_path(str(ROOT / "tools/check-android-apk.py"))
fingerprint = runpy.run_path(str(ROOT / "tools/android-native-freshness.py"))["fingerprint"]


class ToolchainTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("cmake"), "requires CMake")
    def test_android_toolchains_match_min_sdk(self):
        gradle = (ROOT / "frontends/pocket-android/app/build.gradle.kts").read_text()
        sdk = re.search(r"minSdk\s*=\s*(\d+)", gradle).group(1)
        with tempfile.TemporaryDirectory() as ndk:
            probe = Path(ndk) / "build/cmake/android.toolchain.cmake"
            probe.parent.mkdir(parents=True)
            probe.write_text(
                'message(STATUS "target=${ANDROID_ABI}/${ANDROID_PLATFORM}/${ANDROID_STL}")\n'
            )
            for name in ("android-arm64-v8a.toolchain.cmake", "aarch64-linux-android.cmake"):
                for key in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT"):
                    with self.subTest(toolchain=name, variable=key):
                        env = os.environ.copy()
                        env.pop("ANDROID_NDK_HOME", None)
                        env.pop("ANDROID_NDK_ROOT", None)
                        env[key] = ndk
                        output = subprocess.check_output(
                            ["cmake", "-P", ROOT / "build-support/cmake" / name],
                            env=env, text=True,
                        )
                        self.assertIn(f"target=arm64-v8a/android-{sdk}/c++_static", output)


class ManifestTests(unittest.TestCase):
    package = "package: name='com.pockethle.app' versionCode='32' versionName='0.7.6'"

    def test_release_name(self):
        for version in ("0.7.6", "0.8.0-rc.2+local"):
            self.assertEqual(
                APK["release_version"](self.package.replace("0.7.6", version)), version
            )

    def test_bad_release(self):
        for line in (
            "",
            self.package.replace("32", "0"),
            self.package.replace(".app", ".other"),
            self.package.replace("0.7.6", "../unsafe"),
            self.package.split(" versionName")[0],
        ):
            with self.subTest(line=line), self.assertRaises(ValueError):
                APK["release_version"](line)


class PackageTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.apk = Path(temp.name) / "fixture.apk"
        self.entries = {APK["BRIDGE"]: b"synthetic"}
        self.entries.update((key, path.read_bytes()) for key, path in APK["required_assets"](ROOT))

    def verify(self, duplicate=None):
        with ZipFile(self.apk, "w") as archive:
            for name, data in self.entries.items():
                archive.writestr(name, data)
            if duplicate:
                with warnings.catch_warnings():
                    warnings.filterwarnings("ignore", "Duplicate name:", UserWarning)
                    archive.writestr(duplicate, self.entries[duplicate])
        APK["verify"](self.apk)

    def test_complete_package(self):
        self.entries["lib/arm64-v8a/libother.so"] = b"library"
        self.verify()

    def test_missing_and_changed_content(self):
        for name in list(self.entries):
            with self.subTest(asset=name):
                original = self.entries.pop(name)
                with self.assertRaises(ValueError):
                    self.verify()
                self.entries[name] = b"" if name == APK["BRIDGE"] else b"changed"
                with self.assertRaises(ValueError):
                    self.verify()
                self.entries[name] = original

    def test_duplicate_entries(self):
        for name in self.entries:
            with self.subTest(asset=name), self.assertRaises(ValueError):
                self.verify(duplicate=name)

    def test_foreign_abi(self):
        self.entries["lib/x86/libother.so"] = b"library"
        with self.assertRaises(ValueError):
            self.verify()

    def test_shared_shader_sources(self):
        shared = ROOT / "frontends/shared-assets/shaders"
        for name in APK["SHADERS"]:
            self.assertTrue((shared / name).is_file())
            for local in ("pocket-android/app/src/main/assets", "pocket-desktop/src"):
                path = ROOT / "frontends" / local / "shaders" / name
                self.assertFalse(path.exists(), f"Remove stale shader copy: {path}")

    def test_distributed_notices_match(self):
        android = ROOT / "frontends/pocket-android/app/src/main/assets/licenses"
        desktop = ROOT / "frontends/pocket-desktop/licenses"
        for source, packaged in [
            (ROOT / "third-party/ffmpeg/COPYING.LGPLv2.1", android / "FFmpeg-LGPL.txt"),
            (ROOT / "frontends/shared-assets/shaders/smaa/LICENSE.txt", desktop / "SMAA.txt"),
            (desktop / "xbrz-rs-GPL-3.0.txt", android / "xBRZ-LICENSE.txt"),
        ]:
            with self.subTest(file=packaged):
                self.assertEqual(
                    source.read_text(encoding="utf-8"), packaged.read_text(encoding="utf-8")
                )


class NativeInputs(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for name in ("Cargo.toml", "Cargo.lock", ".cargo/config.toml"):
            self.write(name, b"config\n")

    def write(self, name, data):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def test_record_check_and_invalidate(self):
        tool = self.write(
            "tools/android-native-freshness.py",
            (ROOT / "tools/android-native-freshness.py").read_bytes(),
        )
        bridge = self.write(
            "frontends/pocket-android/app/src/main/jniLibs/arm64-v8a/libpockethle_jni.so", b"bridge"
        )

        def run(mode, ok):
            result = subprocess.run([sys.executable, tool, mode], capture_output=True, text=True)
            self.assertEqual(result.returncode == 0, ok, result.stderr)
            if not ok:
                self.assertIn("stale", result.stderr)

        run("check", False)
        run("record", True)
        run("check", True)
        bridge.write_bytes(b"replacement")
        run("check", False)
        run("record", True)
        self.write("crates/pocket-gles/data/libgles_cm-ordinals.json", b"[]")
        run("check", False)
        run("record", True)
        run("invalidate", True)
        run("check", False)

    def test_changed_native_inputs(self):
        baseline = fingerprint(self.root)
        for name in (
            "crates/pocket-gles/src/gpu/shaders/shared_display.frag",
            "crates/pocket-library/data/gizmondo-titles.json",
            "frontends/pocket-android-jni/src/lib.rs",
            "frontends/shared-assets/essentials/Ink.glsl",
            "frontends/shared-assets/essentials/Comic Ink.glslp",
            "build-support/cmake/ndk.cmake",
            "vendor/unicorn-engine-sys/qemu/target/arm/translate.c",
            "vendor/unicorn-engine-sys/CMakeLists.txt",
            "vendor/grovedb-bincode/src/lib.rs",
            "third-party/ffmpeg/ffmpeg.tar.xz",
            "tools/build-android-native.sh",
        ):
            with self.subTest(input=name):
                path = self.write(name, b"first")
                first = fingerprint(self.root)
                self.assertNotEqual(first, baseline)
                path.write_bytes(b"second")
                self.assertNotEqual(first, fingerprint(self.root))
                path.unlink()
                self.assertEqual(baseline, fingerprint(self.root))

    def test_line_endings_only_normalized_for_text(self):
        for name in (
            "crates/game/src/lib.rs",
            "crates/game/assets/test.ttf",
            "crates/game/assets/icon.png",
            "third-party/ffmpeg/test.tar.xz",
        ):
            with self.subTest(input=name):
                path = self.write(name, b"a\r\nb")
                before = fingerprint(self.root)
                path.write_bytes(b"a\nb")
                self.assertEqual(before == fingerprint(self.root), name.endswith(".rs"))

    def test_frontend_assets_do_not_invalidate_jni(self):
        before = fingerprint(self.root)
        self.write("frontends/shared-assets/shaders/reconstruction.vert", b"vertex")
        self.write("frontends/pocket-android/app/build/generated/data.json", b"generated")
        self.write("docs/BUILD.md", b"guide")
        self.assertEqual(before, fingerprint(self.root))


if __name__ == "__main__":
    unittest.main()
