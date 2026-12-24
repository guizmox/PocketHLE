package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class WindowsCeSettingsTest {
    @Test
    fun imageWithoutProfileStillOffersDeviceSettings() {
        val settings = GameSettings.fromJson(JSONObject().put("is_windows_ce", true))
        assertTrue(settings.isCeImage)
        assertNull(settings.windowsCe)
        assertTrue(settings.directKeyboard())
        val saved = settings.copy(windowsCe = "ce3").toJson()
        assertFalse(saved.has("is_windows_ce"))
        assertEquals("ce3", saved.getString("windows_ce"))
    }

    @Test
    fun directKeyboardControlsLayoutIndependentlyOfPlatform() {
        for (ce in listOf(false, true)) {
            val initial = GameSettings.default().copy(windowsCe = if (ce) "ce5" else null)
            assertEquals(ce, initial.directKeyboard())
            for (mode in listOf("normal", "direct")) {
                val json = initial.withControlsMode(mode).toJson()
                assertEquals((mode == "direct") != ce, json.has("direct_keyboard_input"))
                val restored = GameSettings.fromJson(json)
                assertEquals(mode, restored.controlsMode())
                assertEquals(mode == "direct", restored.directKeyboard(ce))
                assertFalse(restored.withControlsMode(if (ce) "direct" else "normal")
                    .toJson().has("direct_keyboard_input"))
            }
        }
    }

    @Test
    fun directKeyboardKeepsTheSavedGrid() {
        val grid = GameSettings.default().withControlsMode("grid")
        val direct = GameSettings.fromJson(grid.withControlsMode("direct").toJson())
        assertEquals("grid", direct.pocketpcControls)
        assertEquals("direct", direct.controlsMode())
        assertEquals("grid", direct.withControlsMode("grid").controlsMode())
    }

    @Test
    fun profileAndFutureMetadataSurviveUnrelatedSettingsChanges() {
        for (profile in listOf("ce211", "ce3", "ce4", "ce5", "ce6")) {
            val source = JSONObject().put("windows_ce", profile)
                .put("future_device_setting", JSONObject().put("value", 42))
            val changed = GameSettings.fromJson(source).copy(rotation = "half").toJson()
            assertEquals(profile, GameSettings.fromJson(changed).windowsCe)
            assertEquals(42, changed.getJSONObject("future_device_setting").getInt("value"))
        }
    }

    @Test
    fun actSyncRequiresAnImageEvenWithDeviceSettings() {
        val source = JSONObject().put("id", "example").put("display_name", "Example")
            .put("executable", "app.exe").put("source_cab", "example.zip")
            .put("settings", JSONObject().put("windows_ce", "ce5"))
        for (platform in listOf("windows_ce", "gizmondo_shell", "gizmondo", "pocket_pc", "unknown")) {
            source.put("platform", platform).put("is_gizmondo", platform.startsWith("gizmondo"))
            val entry = GameEntry.fromJson(source)
            assertEquals(platform in setOf("windows_ce", "gizmondo_shell"), entry.supportsActSync)
        }
    }

    @Test
    fun libraryCategoryComesFromTheRecordedPlatform() {
        val source = JSONObject().put("id", "ce-example").put("display_name", "Windows CE")
            .put("executable", "extracted/Windows/explorer.exe").put("source_cab", "image.zip")
            .put("platform", "windows_ce")
        val entry = GameEntry.fromJson(source)
        assertTrue(entry.isWindowsCe)
        assertFalse(entry.isGizmondo)
        assertFalse(GameEntry.fromJson(source.put("platform", "pocket_pc")).isWindowsCe)
    }
}
