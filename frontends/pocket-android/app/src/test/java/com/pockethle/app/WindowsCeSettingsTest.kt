package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class WindowsCeSettingsTest {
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
