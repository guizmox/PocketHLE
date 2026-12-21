package com.pockethle.app

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ExternalShaderTest {
    @get:Rule val folder = TemporaryFolder()
    private val source = "vec3 pocketEffect(vec3 c, vec2 uv, vec2 t) { return c; }"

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
}
