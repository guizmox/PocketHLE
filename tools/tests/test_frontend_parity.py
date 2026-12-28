"""Cross-check shared option lists without an Android SDK or a display."""
import re
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ANDROID = ROOT / "frontends/pocket-android/app/src/main"
APP = ANDROID / "java/com/pockethle/app"
LIB = ROOT / "crates/pocket-library/src"


def read(path):
    return path.read_text(encoding="utf-8")


def strings(text):
    return re.findall(r'"([^"]*)"', text)


def rust_labels(file, impl):
    body = read(LIB / file).split(f"impl {impl} {{", 1)[1]
    choices = body.split("pub const ALL:", 1)[1].split("= [", 1)[1].split("];", 1)[0]
    labels = dict(re.findall(r'Self::(\w+) => "([^"]+)"', body))
    return [labels[key] for key in re.findall(r"Self::(\w+)", choices)]


class FrontendParity(unittest.TestCase):
    desktop = "\n".join(read(ROOT / "frontends/pocket-desktop/src" / part)
                        for part in ("app.rs", "app/settings_view.rs"))
    game = read(APP / "GameSettingsActivity.kt")

    def test_library_platform_tabs(self):
        expected = ["Gizmondo", "PocketPC/WinMobile", "Windows CE Images"]
        android = read(APP / "MainActivity.kt")
        self.assertEqual(re.findall(r'tabs\.newTab\(\)\.setText\("([^"]+)"', android), expected)
        library = self.desktop.split("fn ui_library(", 1)[1].split("if self.library_tab !=", 1)[0]
        self.assertEqual(re.findall(r'format!\("([^"]+) \(\{\}\)"', library), expected)

    def test_platform_settings(self):
        root = ET.parse(ANDROID / "res/xml/preferences_global.xml").getroot()
        title = "{http://schemas.android.com/apk/res/android}title"
        platforms = next(node for node in root if node.get(title) == "Platforms")
        labels = [node.get(title) for node in platforms.findall("PreferenceScreen")]
        self.assertEqual(labels, ["PocketPC/WinMobile", "Gizmondo"])
        self.assertTrue(set(labels).isdisjoint(node.get(title) for node in root))
        tabs = self.desktop.split('ui.heading("Platforms")', 1)[1].split("] {", 1)[0]
        self.assertEqual(labels, strings(tabs))

    def test_automatic_screen_label(self):
        resources = ET.parse(ANDROID / "res/values/strings.xml")
        label = resources.findtext(".//string-array[@name='screen_entries']/item")
        self.assertEqual(label, "Automatic (PocketPC/WinMobile)")
        self.assertIn(f'ScreenPref::Portrait => "{label}"', read(LIB / "lib.rs"))

    def test_import_steps_are_exhaustive_on_both_frontends(self):
        library = read(LIB / "lib.rs")
        variants = library.split("pub enum ImportReview {", 1)[1].split("\n}", 1)[0]
        names = set(re.findall(r"^    (\w+)", variants, re.MULTILINE))
        self.assertIn("Ready", names)
        expected = {re.sub(r"(?<!^)([A-Z])", r"_\1", name).lower() for name in names}
        activity = read(APP / "MainActivity.kt")
        dispatch = activity.split("private fun showPreparedImport(", 1)[1].split(
            "private fun reviewCabinet(", 1
        )[0]
        steps = re.findall(r'"([a-z_]+)" -> ', dispatch)
        self.assertCountEqual(expected, steps)
        # Both call sites use the same JNI signature. The boolean controls
        # whether a confirmed update can replace installed files.
        self.assertRegex(dispatch, r'"ready"\s*->\s*commitPreparedImport\(token,\s*false,')
        update = activity.split("private fun reviewUpdate(", 1)[1].split(
            "private fun commitPreparedImport(", 1
        )[0]
        self.assertRegex(update, r'setPositiveButton\([^)]*\)\s*\{[^}]*commitPreparedImport\(token,\s*true,')
        self.assertIn("cancelPreparedImport", dispatch.split("else ->", 1)[1])
        desktop = read(ROOT / "frontends/pocket-desktop/src/app/import_review.rs")
        self.assertEqual(names, set(re.findall(r"ImportReview::(\w+)", desktop)))

    def test_application_menu(self):
        labels = self.desktop.split("const GAME_MENU_LABELS:", 1)[1].split("];", 1)[0]
        resources = ET.parse(ANDROID / "res/values/strings.xml")
        names = {node.get("name"): node.text for node in resources.findall("string")}
        adapter = read(APP / "GameAdapter.kt")
        items = re.findall(
            r'popup.menu.add\(0, (\d+), (\d+), (.+?)\)',
            adapter,
        )
        # Android puts the Desktop Features shortcut after Settings.
        expected = strings(labels)
        expected.insert(expected.index("Settings") + 1, "Shaders")
        self.assertIn("8 -> onShaders(entry)", adapter)
        ordered = sorted(items, key=lambda row: int(row[1]))
        self.assertEqual([int(row[0]) for row in ordered], [4, 2, 3, 0, 8, 6, 7, 1, 5])
        self.assertEqual(
            [names[x[9:]] if x.startswith("R.string.") else x.strip('"') for _, _, x in ordered],
            expected,
        )

    def test_frame_limits(self):
        labels = rust_labels("frame_rate.rs", "FrameRateLimit")
        android = read(APP / "SettingsActivity.kt").split("fun SeekBarPreference.bindFrameRate", 1)[1]
        limits = strings(android.split("val limits = listOf(", 1)[1].split(")", 1)[0])
        self.assertEqual(limits, [s.lower().removesuffix(" fps") for s in labels])
        self.assertIn("FrameRateLimit::ALL", self.desktop)
        self.assertIn("bindFrameRate(", self.game)

    def test_emulator_options(self):
        android = read(APP / "SettingsActivity.kt")
        for label in (
            "Tilt input (accelerometer)", "GPU rendering", "Frame rate limit",
            "Show FPS on game screen", "Show IPS on game screen", "Show CPU/GPU/RAM usage",
        ):
            self.assertIn(label, android)
            self.assertIn(label, self.desktop)
        for source in (android, self.desktop):
            self.assertIn("Gizmondo Real Hardware Speed Emulation", source)
            self.assertIn("gizmondo_real_speed", source)
            self.assertIn("400 MHz S3C2440 CPU and GoForce 4500 GPU", source)
            self.assertNotIn("pocketpc_gpu_timing", source)
            self.assertNotIn("pocketpc_processor", source)

    def test_per_game_processor_choices(self):
        jni = read(ROOT / "frontends/pocket-android-jni/src/lib.rs")
        self.assertIn("PocketPcProfile::all()", jni)
        self.assertIn("PocketPcProfile::all()", self.desktop)
        self.assertIn('optJSONArray("processor_profiles")', self.game)
        self.assertIn("&mut draft.pocketpc_profile", self.desktop)
        root = ET.parse(ANDROID / "res/xml/preferences_game.xml").getroot()
        self.assertEqual(root[0].get("{http://schemas.android.com/apk/res/android}key"),
                         "pocketpc_profile")
        activity = read(APP / "MainActivity.kt")
        self.assertIn('options("processor_profiles")', activity)
        self.assertLess(activity.index('label("Processor profile")'),
                        activity.index('label("Orientation")'))
        prompt = read(ROOT / "frontends/pocket-desktop/src/app/import_prompts.rs")
        self.assertLess(prompt.index("settings_view::processor_profile("),
                        prompt.index("advice.choose_gpu_profile"))

    def test_device_and_graphics(self):
        jni = read(ROOT / "frontends/pocket-android-jni/src/lib.rs")
        self.assertIn('"ce_versions": pocket_library::windows_ce::PocketPcVersion::ALL', jni)
        self.assertIn('optJSONArray("ce_versions")', self.game)
        self.assertIn('settings["is_windows_ce"] = entry.is_windows_ce()', jni)
        self.assertIn('val image = current.isCeImage', self.game)
        self.assertIn('it.getString("label")', self.game)
        self.assertIn('it.getString("value")', self.game)
        self.assertIn("PocketPcVersion::ALL", self.desktop)
        gpu = self.game.split('("gpu_compatibility_profile")', 1)[1].split("entries = arrayOf(", 1)[1]
        self.assertEqual(strings(gpu.splitlines()[0]), rust_labels("gpu_profile.rs", "GpuCompatibilityProfile"))
        for label in ["Default (WM 6.x)", "Linear scanlines (default)", "Rotated LCD columns"]:
            self.assertIn(label, self.game)
            self.assertIn(label, self.desktop)

    def test_information(self):
        info = read(APP / "GameInformation.kt")
        desktop = re.findall(r'detail_section\(ui, "(.*?)", &analysis\.(\w+)\)', self.desktop)
        self.assertEqual(len(desktop), 7)
        self.assertEqual([(k, v) for v, k in desktop], re.findall(r'"(\w+)" to "([A-Z &]+)"', info))
        for source in (info, self.desktop):
            self.assertIn("Technical details / detection evidence", source)

    def test_controls(self):
        keys = strings(self.game.split(").forEachIndexed { index, name", 1)[0].rsplit("listOf(", 1)[1])
        self.assertEqual(keys[:7], [
            "dpad_deadzone", "pocketpc_tilt_input", "accelerometer_arrows",
            "accelerometer_output", "pocketpc_phone_softkeys", "pocketpc_swap_button_groups",
            "pocketpc_controls",
        ])
        for source in (self.game, self.desktop):
            self.assertIn("Left: F1 / 1 above Enter / 7. Right: 3 / F2 above 9 / 5.", source)


if __name__ == "__main__":
    unittest.main()
