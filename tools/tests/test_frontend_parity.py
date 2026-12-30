"""Cross-check shared option lists without an Android SDK or a display.

Tabs, platforms and information use frontend-parity.tsv. The other eight
checks still have explicit source dependencies (paths relative to each app).

* Automatic label: pocket-library/src/lib.rs, values/strings.xml.
* Import: ImportReview in that lib.rs, app/import_review.rs, MainActivity.kt.
* Menu: app.rs, GameAdapter.kt, values/strings.xml (Android adds Shaders).
* Frame limits: frame_rate.rs, desktop settings, SettingsActivity.kt and
  GameSettingsActivity.kt.
* Emulator: desktop settings and SettingsActivity.kt.
* Processor: desktop settings, app/import_prompts.rs, JNI lib.rs,
  MainActivity.kt, GameSettingsActivity.kt and xml/preferences_game.xml.
* Device/graphics: desktop settings, gpu_profile.rs, JNI lib.rs and
  GameSettingsActivity.kt.
* Controls: desktop settings and GameSettingsActivity.kt.

Desktop settings currently span app.rs and app/settings_view.rs.
"""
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


DESKTOP = ROOT / "frontends/pocket-desktop/src"


def reference(*groups):
    rows = read(LIB.parent / "tests/data/frontend-parity.tsv").splitlines()
    return [(key, label) for group, key, label in (row.split("\t") for row in rows)
            if group in groups]


class FrontendParity(unittest.TestCase):
    desktop = "\n".join(read(DESKTOP / part) for part in ("app.rs", "app/settings_view.rs"))
    game = read(APP / "GameSettingsActivity.kt")

    # Look for consumers across the launcher, regardless of the owning method.
    launcher = "\n".join(read(path) for path in
                         [DESKTOP / "app.rs", *sorted((DESKTOP / "app").rglob("*.rs"))])
    rust = read(DESKTOP / "app/frontend_choices.rs").partition("#[cfg(test)]")[0]
    kotlin = read(APP / "FrontendChoices.kt")

    def test_library_platform_tabs(self):
        android = re.findall(r'^\s*(\w+)\("([^"]+)"\)', self.kotlin, re.MULTILINE)
        self.assertEqual(android, reference("tab"))
        tabs = re.findall(r'LibraryTab::(\w+),\s*"([^"]+)"', self.rust)
        self.assertEqual(tabs, reference("tab", "desktop_tab"))
        activity = read(APP / "MainActivity.kt")
        self.assertRegex(activity, r"in\s+LibraryTab\.entries\s*\)")
        self.assertIn("tabs.newTab().setText(page.label)", activity)
        self.assertIn("LibraryTab.entries[tab.position]", activity)
        self.assertRegex(
            self.launcher,
            r"in\s+frontend_choices::library_tabs\(\s*gizmondo\.len\(\),\s*"
            r"pocketpc\.len\(\),\s*wince\.len\(\),?\s*\)\s*\{",
        )
        self.assertRegex(self.launcher, r"selectable_value\(\s*ui,\s*&mut self\.library_tab,")

    def test_platform_settings(self):
        root = ET.parse(ANDROID / "res/xml/preferences_global.xml").getroot()
        ns = "{http://schemas.android.com/apk/res/android}"
        platforms = next(node for node in root if node.get(ns + "key") == "platforms")
        self.assertEqual(platforms.get(ns + "title"), "Platforms")
        android = [(node.get(ns + "key"), node.get(ns + "title"))
                   for node in platforms.findall("PreferenceScreen")]
        self.assertEqual(android, reference("platform"))
        self.assertTrue({label for _, label in android}.isdisjoint(node.get(ns + "title") for node in root))
        settings = read(APP / "SettingsActivity.kt")
        self.assertIn("R.xml.preferences_global", settings)
        for key, _ in android:
            self.assertIn(f'PreferenceScreen>("{key}")', settings)
        screens = {"PocketPcOptions": "pocketpc_options", "GizmondoOptions": "gizmondo_options"}
        pages = re.findall(r'Screen::(\w+),\s*"([^"]+)"', self.rust)
        self.assertEqual([(screens[page], label) for page, label in pages], android)
        self.assertIn('ui.heading("Platforms")', self.launcher)
        self.assertRegex(self.launcher, r"in\s+frontend_choices::PLATFORMS\s*\{")
        self.assertIn("selectable_value(ui, &mut self.screen, page, label)", self.launcher)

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
        expected = reference("info")
        self.assertEqual(len(expected), 7)
        sections = re.findall(r'\("([^"]+)",\s*&data\.(\w+)\)', self.rust)
        self.assertEqual([(key, title) for title, key in sections], expected)
        self.assertEqual(re.findall(r'"(\w+)"\s+to\s+"([^"]+)"', self.kotlin), expected)
        self.assertRegex(info, r"in\s+informationSections\s*\)")
        self.assertIn("metadata.optJSONArray(key)", info)
        self.assertIn("text(heading, true)", info)
        self.assertRegex(self.launcher, r"in\s+frontend_choices::information\([^)]+\)\s*\{")
        self.assertIn("detail_section(ui, title, rows)", self.launcher)
        for source in (info, self.launcher):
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
