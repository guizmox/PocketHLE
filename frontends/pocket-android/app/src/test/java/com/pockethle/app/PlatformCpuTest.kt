package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class PlatformCpuTest {
    @Test fun platformProfilesRoundTripIndependently() {
        val defaults = LauncherConfig.fromJson(JSONObject())
        assertEquals("arm", defaults.pocketpcProcessor)
        assertFalse(defaults.gizmondoRealSpeed)
        for (cpu in listOf("arm", "sa1110", "s3c2440", "pxa255", "pxa270")) {
            for (enabled in listOf(false, true)) {
                val json = defaults.copy(pocketpcProcessor = cpu, gizmondoRealSpeed = enabled).toJson()
                assertEquals(cpu, json.getString("pocketpc_processor"))
                assertEquals(enabled, json.getBoolean("gizmondo_real_speed"))
                val saved = LauncherConfig.fromJson(json)
                assertEquals(cpu, saved.pocketpcProcessor)
                assertEquals(enabled, saved.gizmondoRealSpeed)
            }
        }
    }
}
