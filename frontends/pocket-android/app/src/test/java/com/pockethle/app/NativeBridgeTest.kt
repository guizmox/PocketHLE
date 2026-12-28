package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

internal fun requireHostBridge() {
    // The JVM needs a host build of the same JNI library used on Android.
    val paths = System.getProperty("java.library.path").orEmpty().split(java.io.File.pathSeparator)
    org.junit.Assume.assumeTrue(paths.any { java.io.File(it, System.mapLibraryName("pockethle_jni")).isFile })
}

class NativeBridgeTest {
    @get:Rule val folder = TemporaryFolder()

    @Test fun customHardwareProfileRoundTripsWithoutOverwritingAnotherProfile() {
        requireHostBridge()
        val root = folder.root.absolutePath
        fun call(action: String, data: ByteArray? = null) =
            JSONObject(NativeBridge.hardwareProfiles(root, action, "devices", "lab_device", data))
        fun listed(): JSONObject? {
            val files = call("list").getJSONArray("files")
            return List(files.length()) { files.getJSONObject(it) }.find { it.getString("id") == "lab_device" }
        }
        val text = """
            id = "lab_device"
            name = "Étalonnage"
            platform = "pocketpc"
            cpu = "pxa270_624"
            gpu = "intel2700g"
        """.trimIndent()
        assertNull(listed())
        val choices = call("choices").getJSONArray("processor_profiles")
        assertEquals("unicorn", choices.getJSONObject(0).getString("id"))
        assertTrue(call("import", ByteArray(16385)).has("error"))
        assertFalse(call("import", text.toByteArray()).has("error"))
        assertFalse(requireNotNull(listed()).getBoolean("builtin"))
        assertTrue(call("import", text.replace("Étalonnage", "Update").toByteArray()).has("error"))
        assertEquals(text, call("export").getString("text"))
        folder.root.resolve("library.json").writeText("""
            {"games":[{"id":"probe","display_name":"Test game","executable":"game.exe","source_cab":"game.cab",
              "settings":{"pocketpc_profile":"lab_device","gpu_compatibility_profile":"adreno200"}}]}
        """.trimIndent())
        assertTrue(requireNotNull(listed()).getString("warning").contains("Test game"))
        assertFalse(call("delete").has("error"))
        assertNull(listed())
        val saved = JSONObject(NativeBridge.readGameSettings(root, "probe"))
        assertEquals("unicorn", saved.getString("pocketpc_profile"))
        assertEquals("adreno200", saved.getString("gpu_compatibility_profile"))
    }
}
