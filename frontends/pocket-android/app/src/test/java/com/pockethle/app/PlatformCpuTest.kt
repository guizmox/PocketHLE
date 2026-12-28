package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class PlatformCpuTest {
    @Test fun onlyGizmondoSpeedIsGlobal() {
        val defaults = LauncherConfig.fromJson(JSONObject())
        assertFalse(defaults.gizmondoRealSpeed)
        val json = defaults.copy(gizmondoRealSpeed = true).toJson()
        assertFalse(json.has("pocketpc_profile"))
        assertEquals(true, LauncherConfig.fromJson(json).gizmondoRealSpeed)
    }

    @Test fun processorChoiceBelongsToOneGameAndPreservesTheManualDriver() {
        val defaults = GameSettings.fromJson(JSONObject())
        assertEquals("unicorn", defaults.pocketpcProfile)
        for (profile in listOf(
            "unicorn", "sa1110", "s3c2440", "pxa255", "lab_device-416",
            "pxa270_520", "pxa270_520_goforce5500", "pxa270_624", "pxa270_624_intel2700g",
        )) {
            val json = defaults.copy(pocketpcProfile = profile, gpuCompatibilityProfile = "adreno200").toJson()
            assertEquals(profile, json.getString("pocketpc_profile"))
            assertFalse(json.has("gizmondo_real_speed"))
            val saved = GameSettings.fromJson(json.put("effective_gpu_driver", JSONObject.NULL))
            assertEquals(profile, saved.pocketpcProfile)
            assertFalse(saved.toJson().has("effective_gpu_driver"))
            assertEquals("adreno200", saved.copy(pocketpcProfile = "unicorn").gpuCompatibilityProfile)
            assertEquals("unicorn", GameSettings.default().pocketpcProfile)
        }
    }
}
