package com.pockethle.app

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
        val json = original.copy(displayShader = "A.glslp", shaderParameters = mapOf("GAIN" to 0.6f)).toJson()
        assertTrue(json.getBoolean("unrelated"))
        val loaded = GameSettings.fromJson(json)
        assertEquals("A.glslp", loaded.displayShader)
        assertEquals("smaa", loaded.upscaleFilter)
        assertEquals(mapOf("GAIN" to 0.6f), loaded.shaderParameters)
        assertEquals("", GameSettings.fromJson(loaded.copy(displayShader = "").toJson()).displayShader)
    }

    @Test fun boundedDocument() {
        assertEquals(source, ExternalShader.read(("\uFEFF// test\r\n" + source).byteInputStream()).trim())
        for (text in listOf("", "void main() {}", "#include \"x\"\n$source", "$source $source",
            source.replace("return", "while(true) return"), source + " ".repeat(16384))) {
            assertTrue(runCatching { ExternalShader.read(text.byteInputStream()) }.isFailure)
        }
    }

    @Test fun sharedCopyNeverOverwritesOrEscapes() {
        val root = folder.root.absolutePath
        ExternalShader.install(root, "Demo.glsl", source.toByteArray())
        for (name in listOf("../escape.glsl", "nested/f.glsl", "Demo.glsl", "wrong.glslp")) {
            assertTrue(runCatching { ExternalShader.install(root, name, source.toByteArray()) }.isFailure)
        }
        assertEquals(source, ExternalShader.files(root).single().readText())
        ExternalShader.install(root, "Keep.glsl", source.toByteArray())
        assertTrue(runCatching { ExternalShader.remove(root, "../escape.glsl") }.isFailure)
        ExternalShader.remove(root, "Demo.glsl")
        assertEquals("Keep.glsl", ExternalShader.files(root).single().name)
        assertTrue(runCatching { ExternalShader.remove(root, "Demo.glsl") }.isFailure)
    }

    @Test fun presetOwnsItsSourceAndRejectsUnsupportedFeatures() {
        val root = folder.root.absolutePath
        // The JVM needs a host build of the same JNI library used on Android.
        val paths = System.getProperty("java.library.path").orEmpty().split(java.io.File.pathSeparator)
        org.junit.Assume.assumeTrue(paths.any { java.io.File(it, System.mapLibraryName("pockethle_jni")).isFile })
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
        assertEquals(false, ExternalShader.load(a).preset?.passes?.single()?.linear)
        ExternalShader.remove(root, "A.glslp")
        assertFalse(a.exists())
        assertEquals(source, ExternalShader.load(ExternalShader.files(root).single()).preset?.passes?.single()?.code)
        ExternalShader.install(root, "A.glslp", bytes, listOf(pass))
        val pair = "shaders=2\nshader0=first.glsl\nscale_type_x0=viewport\nshader1=second.glsl\nGAIN=0.5".toByteArray()
        val second = ExternalShader.Document("second.glsl", ("#pragma parameter GAIN \"Gain\" 0.1 0 1 0.1\n" + source).toByteArray())
        val first = pass.copy(name = "first.glsl")
        assertTrue(runCatching { ExternalShader.install(root, "Pair.glslp", pair, listOf(first)) }.isFailure)
        ExternalShader.install(root, "Pair.glslp", pair, listOf(first, second))
        val preset = ExternalShader.load(ExternalShader.files(root).last()).preset!!
        assertEquals(2, preset.passes.size)
        assertTrue(preset.passes.first().viewportX)
        assertFalse(preset.passes.first().viewportY)
        assertEquals(0.5f, preset.parameters.single().default)
        ExternalShader.remove(root, "Pair.glslp")
        ExternalShader.install(root, "Pair.glslp", pair, listOf(first, second))
    }
}
