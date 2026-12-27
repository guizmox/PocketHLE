package com.pockethle.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ExternalShaderTest {
    @get:Rule val folder = TemporaryFolder()
    private val source = "vec3 pocketEffect(vec3 c, vec2 uv, vec2 t) { return c; }"

    @Test fun gameChoiceRoundTripsIndependentlyOfFilterAndOtherSettings() {
        val old = org.json.JSONObject().put("upscale_filter", "smaa").put("unrelated", true)
        val original = GameSettings.fromJson(old)
        assertEquals("", original.displayShader)
        val json = original.copy(displayShader = "A.glslp", graphicsPack = "Blue.phgfx", shaderParameters = mapOf("GAIN" to 0.6f)).toJson()
        assertTrue(json.getBoolean("unrelated"))
        val loaded = GameSettings.fromJson(json)
        assertEquals("A.glslp", loaded.displayShader)
        assertEquals("Blue.phgfx", loaded.graphicsPack)
        assertEquals("smaa", loaded.upscaleFilter)
        assertEquals(mapOf("GAIN" to 0.6f), loaded.shaderParameters)
        assertEquals("", GameSettings.fromJson(loaded.copy(displayShader = "").toJson()).displayShader)
    }

    @Test fun boundedDocument() {
        requireHostBridge()
        assertEquals(source, ExternalShader.read(("\uFEFF// test\r\n" + source).byteInputStream()).trim())
        for (text in listOf("", "void main() {}", "#include \"x\"\n$source", "$source $source",
            source.replace("return", "while(true) return"), source + " ".repeat(16384))) {
            assertTrue(runCatching { ExternalShader.read(text.byteInputStream()) }.isFailure)
        }
    }

    @Test fun sharedCopyNeverOverwritesOrEscapes() {
        requireHostBridge()
        val root = folder.root.absolutePath
        ExternalShader.install(root, "Demo.glsl", source.toByteArray())
        for (name in listOf("../escape.glsl", "nested/f.glsl", "Demo.glsl", "wrong.glslp",
            "K.glsl", "Demo.gLſL")) {
            assertTrue(runCatching { ExternalShader.install(root, name, source.toByteArray()) }.isFailure)
        }
        assertEquals(source, ExternalShader.files(root).single().readText())
        assertTrue(runCatching { ExternalShader.load(root, "../escape.glsl") }.isFailure)
    }

    @Test fun standaloneExportAndRemovalOnlyAffectTheSelectedCopy() {
        requireHostBridge()
        val root = folder.root.canonicalPath
        ExternalShader.install(root, "Demo.glsl", source.toByteArray())
        ExternalShader.install(root, "Keep.GLSL", source.toByteArray())
        val zip = exported(root, "Demo.glsl")
        assertTrue(runCatching { ExternalShader.remove(root, "../escape.glsl") }.isFailure)
        ExternalShader.remove(root, "Demo.glsl")
        assertTrue(runCatching { ExternalShader.load(root, "Demo.glsl") }.isFailure)
        assertEquals("Keep.GLSL", ExternalShader.files(root).single().name)
        assertTrue(runCatching { ExternalShader.remove(root, "Demo.glsl") }.isFailure)
        assertEquals("Demo.glsl", ExternalShader.importZip(root, folder.root, zip.inputStream()))
        assertEquals(source, ExternalShader.files(root).single { it.name == "Demo.glsl" }.readText())
    }

    private fun exported(root: String, name: String): ByteArray {
        val output = java.io.ByteArrayOutputStream()
        ExternalShader.export(root, name, folder.root, output)
        return output.toByteArray()
    }

    private fun requireHostBridge() {
        // The JVM needs a host build of the same JNI library used on Android.
        val paths = System.getProperty("java.library.path").orEmpty().split(java.io.File.pathSeparator)
        org.junit.Assume.assumeTrue(paths.any { java.io.File(it, System.mapLibraryName("pockethle_jni")).isFile })
    }

    @Test fun multiMaterialAndTunedPacksRoundTripWithoutChangingTheRules() {
        requireHostBridge()
        val root = folder.root.canonicalPath
        for (name in listOf("ChicaneDuo.phgfx", "ChicaneTuned.phgfx")) {
            val file = java.io.File("../../../examples/shaders/$name")
            ExternalShader.install(root, file.name, file.readBytes())
            assertEquals(file.name, ExternalShader.files(root, "GZGA200016").single().name)
            assertTrue(ExternalShader.files(root, "other").isEmpty())
            val output = java.io.ByteArrayOutputStream()
            ExternalShader.export(root, file.name, folder.root, output)
            java.util.zip.ZipInputStream(output.toByteArray().inputStream()).use {
                assertEquals(file.name, it.nextEntry.name)
                assertTrue(file.readBytes().contentEquals(it.readBytes()))
                assertTrue(it.nextEntry == null)
            }
            ExternalShader.remove(root, file.name)
            assertEquals(file.name, ExternalShader.importZip(root, folder.root, output.toByteArray().inputStream()))
            ExternalShader.remove(root, file.name)
            assertTrue(ExternalShader.files(root).isEmpty())
        }
    }

    @Test fun rawTextureOnlyDescriptorRequiresArchive() {
        requireHostBridge()
        val root = folder.root.canonicalPath
        val descriptor = """{"version":1,"game":"Test","material":{"texture_only":true,"unit":0,"env":"Replace",
            "alpha_test":false,"blend":false,"texture":{"width":4,"height":4,"format":6408,"crc32":1}},
            "color":[[1,0,0],[0,1,0],[0,0,1]]}""".toByteArray()
        assertEquals("Test", NativeBridge.graphicsPackTarget(descriptor))
        val error = runCatching { ExternalShader.install(root, "Missing.phgfx", descriptor) }.exceptionOrNull()
        assertTrue(error?.message.orEmpty().contains("ZIP"))
        assertTrue(ExternalShader.files(root).isEmpty())
    }

    @Test fun graphicsPackIsLimitedToItsGame() {
        requireHostBridge()
        val root = folder.root.canonicalPath
        val file = java.io.File("../../../examples/shaders/ChicaneBlue.phgfx")
        ExternalShader.install(root, file.name, file.readBytes())
        assertEquals(file.name, ExternalShader.files(root, "GZGA200016").single().name)
        assertTrue(ExternalShader.files(root, "other").isEmpty())
        assertTrue(runCatching { ExternalShader.install(root, "bad.phgfx", "{}".toByteArray()) }.isFailure)
        ExternalShader.remove(root, file.name)
        assertTrue(ExternalShader.files(root).isEmpty())
    }

    @Test fun completePackCopiesBothSelectionsWithoutActivatingThem() {
        requireHostBridge()
        val root = folder.root.canonicalPath
        val id = "GZGA200016"
        folder.newFile("library.json").writeText("""
            {"games":[{"id":"$id","display_name":"Chicane","executable":"game.exe","source_cab":"game.cab",
              "settings":{"display_shader":"DetailColor.glslp","graphics_pack":"ChicaneGloss.phgfx",
                "shader_parameters":{"DETAIL":0.8}}}]}
        """.trimIndent())
        val examples = java.io.File("../../../examples/shaders")
        val sources = listOf("DetailPass.glsl", "ColorPass.glsl").map {
            ExternalShader.Document(it, examples.resolve("Retro/shaders/$it").readBytes())
        }
        ExternalShader.install(root, "DetailColor.glslp", examples.resolve("Retro/DetailColor.glslp").readBytes(), sources)
        ExternalShader.install(root, "ChicaneGloss.phgfx", examples.resolve("ChicaneGloss.phgfx").readBytes())
        val output = java.io.ByteArrayOutputStream()
        ExternalShader.export(root, "Tour.zip", folder.root, output, id)
        assertEquals("Tour.zip", ExternalShader.importZip(root, folder.root, output.toByteArray().inputStream()))
        val preset = checkNotNull(ExternalShader.load(root, "Tour.glslp").preset)
        assertEquals(2, preset.passes.size)
        assertEquals(0.8f, preset.parameters.single { it.id == "DETAIL" }.default)
        assertTrue(ExternalShader.files(root, id).any { it.name == "Tour.phgfx" })
        assertFalse(ExternalShader.files(root, "other").any { it.name == "Tour.phgfx" })
        val saved = GameSettings.fromJson(JSONObject(NativeBridge.readGameSettings(root, id)))
        assertEquals("DetailColor.glslp", saved.displayShader)
        assertEquals("ChicaneGloss.phgfx", saved.graphicsPack)
    }

    @Test fun tuningMergesOnlyIntoTheSelectedPreset() {
        requireHostBridge()
        val root = folder.root.canonicalPath
        folder.newFile("library.json").writeText("""
            {"games":[{"id":"a","display_name":"A","executable":"game.exe","source_cab":"a.cab",
              "settings":{"display_shader":"Gain.glslp","graphics_pack":"Gloss.phgfx","rotation":"cw90"}}]}
        """.trimIndent())
        fun read() = JSONObject(NativeBridge.readGameSettings(root, "a"))
        val rotation = read().getString("rotation")
        NativeBridge.saveShaderParameters(root, "a", "Gain.glslp", """{"GAIN":0.8}""")
        assertTrue(runCatching { NativeBridge.saveShaderParameters(root, "a", "Old.glslp", "{}") }.isFailure)
        val saved = read()
        assertEquals(rotation, saved.getString("rotation"))
        assertEquals("Gloss.phgfx", saved.getString("graphics_pack"))
        assertEquals(0.8, saved.getJSONObject("shader_parameters").getDouble("GAIN"), 0.0001)
        NativeBridge.saveShaderParameters(root, "a", "Gain.glslp", "{}")
        assertTrue(GameSettings.parameters(read()).isEmpty())
    }

    @Test fun savedGameSettingsDriveTheInstalledEffectAndRemoval() {
        requireHostBridge()
        val root = folder.root.canonicalPath
        folder.newFile("library.json").writeText("""
            {"games":[
              {"id":"a","display_name":"A","executable":"game.exe","source_cab":"a.cab"},
              {"id":"b","display_name":"B","executable":"game.exe","source_cab":"b.cab"}
            ]}
        """.trimIndent())
        fun read(id: String): GameSettings {
            val json = JSONObject(NativeBridge.readGameSettings(root, id))
            assertFalse(json.toString(), json.has("error"))
            return GameSettings.fromJson(json)
        }
        val shader = """
            #pragma parameter GAIN "Gain" 0.5 0 1 0.1
            VERTEX FRAGMENT COMPAT_ATTRIBUTE vec4 VertexCoord; COMPAT_ATTRIBUTE vec4 TexCoord;
        """.trimIndent()
        val doc = ExternalShader.Document("pass.glsl", shader.toByteArray())
        val preset = "shaders=2\nshader0=pass.glsl\nshader1=pass.glsl"
        ExternalShader.install(root, "Gain.glslp", preset.toByteArray(), listOf(doc))
        val exported = exported(root, "Gain.glslp")
        val entries = mutableMapOf<String, ByteArray>()
        java.util.zip.ZipInputStream(exported.inputStream()).use { input ->
            while (true) {
                val entry = input.nextEntry ?: break
                entries[entry.name] = input.readBytes()
            }
        }
        val descriptor = entries.getValue("Gain.glslp")
        val docs = LibretroPreset.parse(descriptor).passes.map {
            assertTrue(it.source.startsWith("sources/"))
            ExternalShader.Document(it.source.substringAfter('/'), entries.getValue(it.source))
        }
        ExternalShader.install(root, "Again.glslp", descriptor, docs)
        assertEquals(2, ExternalShader.load(root, "Again.glslp").preset!!.passes.size)
        val values = mapOf("a" to 0.3f, "b" to 0.8f)
        for ((id, gain) in values) {
            val settings = read(id).copy(displayShader = "Gain.glslp", graphicsPack = "Blue.phgfx", upscaleFilter = "smaa",
                shaderParameters = mapOf("GAIN" to gain))
            val saved = JSONObject(NativeBridge.writeGameSettings(root, id, settings.toJson().toString()))
            assertTrue(saved.toString(), saved.optBoolean("ok"))
        }
        for ((id, gain) in values) {
            val settings = read(id)
            val effect = ExternalShader.load(root, settings.displayShader, settings.shaderParameters)
            assertEquals(gain, effect.preset!!.parameters.single().value(effect.values))
        }
        val copy = NativeBridge.saveShaderPreset(root, "Gain.glslp", "My Gain", """{"GAIN":0.8}""")
        assertEquals("My Gain.glslp", copy)
        assertTrue(runCatching { NativeBridge.saveShaderPreset(root, copy, "My Gain", "{}") }.isFailure)
        val zip = exported(root, copy)
        ExternalShader.remove(root, copy)
        assertEquals(copy, ExternalShader.importZip(root, folder.root, zip.inputStream()))
        assertEquals("Gain.glslp", read("a").displayShader)
        ExternalShader.remove(root, "Gain.glslp")
        val variant = checkNotNull(ExternalShader.load(root, copy).preset)
        assertEquals(2, variant.passes.size)
        assertEquals(0.8f, variant.parameters.single().default)
        for (id in values.keys) {
            val settings = read(id)
            assertEquals("", settings.displayShader)
            assertEquals("Blue.phgfx", settings.graphicsPack)
            assertTrue(settings.shaderParameters.isEmpty())
            assertEquals("smaa", settings.upscaleFilter)
        }
    }

    @Test fun presetOwnsItsSourceAndRejectsUnsupportedFeatures() {
        requireHostBridge()
        val root = folder.root.absolutePath
        val descriptor = "shaders = 1\nshader0 = shaders/Copy.glsl\nfilter_linear0 = false"
        val bytes = descriptor.toByteArray()
        val source = "VERTEX FRAGMENT COMPAT_ATTRIBUTE vec4 VertexCoord; COMPAT_ATTRIBUTE vec4 TexCoord;"
        val pass = ExternalShader.Document("Copy.glsl", source.toByteArray())
        for (invalid in listOf("shaders=2", "textures=LUT", "feedback_pass=0", "scale_type0=source", "#reference a")) {
            assertTrue(runCatching { LibretroPreset.parse("$descriptor\n$invalid".toByteArray()) }.isFailure)
        }
        assertTrue(runCatching { LibretroPreset.parse(descriptor.replace("shaders/", "../").toByteArray()) }.isFailure)
        assertTrue(runCatching { ExternalShader.install(root, "A.glslp", bytes, listOf(pass.copy(name = "B.glsl"))) }.isFailure)
        ExternalShader.install(root, "A.glslp", bytes, listOf(pass))
        ExternalShader.install(root, "B.glslp", bytes, listOf(pass))
        assertTrue(runCatching { ExternalShader.install(root, "A.glslp", bytes, listOf(pass)) }.isFailure)
        val a = ExternalShader.files(root).first()
        assertEquals(false, ExternalShader.load(root, a.name).preset?.passes?.single()?.linear)
        ExternalShader.remove(root, "A.glslp")
        assertFalse(a.exists())
        assertEquals(source, ExternalShader.load(root, "B.glslp").preset?.passes?.single()?.code)
        ExternalShader.install(root, "A.glslp", bytes, listOf(pass))
        val pair = "shaders=2\nshader0=first.glsl\nscale_type_x0=viewport\nshader1=second.glsl\nGAIN=0.5".toByteArray()
        val second = ExternalShader.Document("second.glsl", ("#pragma parameter GAIN \"Gain\" 0.1 0 1 0.1\n" + source).toByteArray())
        val first = pass.copy(name = "first.glsl")
        assertTrue(runCatching { ExternalShader.install(root, "Pair.glslp", pair, listOf(first)) }.isFailure)
        ExternalShader.install(root, "Pair.glslp", pair, listOf(first, second))
        val preset = ExternalShader.load(root, "Pair.glslp").preset!!
        assertEquals(2, preset.passes.size)
        assertTrue(preset.passes.first().viewportX)
        assertFalse(preset.passes.first().viewportY)
        assertEquals(0.5f, preset.parameters.single().default)
        ExternalShader.remove(root, "Pair.glslp")
        ExternalShader.install(root, "Pair.glslp", pair, listOf(first, second))
    }
}
