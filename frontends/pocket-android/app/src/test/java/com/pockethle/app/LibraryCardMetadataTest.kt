package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class LibraryCardMetadataTest {
    @Test fun liveSearchRespectsPlatformTitleAndCatalogueOrder() {
        val raw = JSONObject().put("id", "a").put("display_name", "Game Pass")
            .put("executable", "demo.exe").put("source_cab", "demo.zip")
        val first = GameEntry.fromJson(raw)
        val second = first.copy(id = "b", displayName = "Asphalt")
        val other = first.copy(id = "c", isGizmondo = true)
        val ce = first.copy(id = "d", isWindowsCe = true)
        val games = listOf(first, other, ce, second)
        assertEquals(listOf(first, second), games.libraryResults(false, false, "a"))
        assertEquals(listOf(second), games.libraryResults(false, false, "ASP"))
        assertEquals(listOf(other), games.libraryResults(false, true, "pass"))
        assertEquals(listOf(ce), games.libraryResults(true, false, "PASS"))
        assertTrue(games.libraryResults(false, false, "demo").isEmpty())
        assertEquals(listOf(first, second), games.libraryResults(false, false, ""))
    }

    @Test fun nativeCardSnapshotSuppliesPlatformWithoutPerCardBridgeCalls() {
        val raw=JSONObject().put("id","card").put("display_name","Game")
            .put("executable","game.exe").put("source_cab","game.zip")
            .put("is_gizmondo",true).put("graphics_api","OpenGL ES").put("custom_settings",true)
        val card=GameEntry.fromJson(raw)
        assertTrue(card.isGizmondo);assertTrue(card.customSettings);assertEquals("OpenGL ES",card.graphicsApi)
        raw.put("is_gizmondo",false).put("custom_settings",false)
        assertFalse(GameEntry.fromJson(raw).isGizmondo)
        assertFalse(GameEntry.fromJson(raw).customSettings)
    }
}
