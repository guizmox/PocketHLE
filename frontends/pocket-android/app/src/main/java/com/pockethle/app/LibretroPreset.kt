package com.pockethle.app

import android.opengl.GLES30.*

/** A single combined GLSL document, drawn directly to the presentation viewport. */
internal data class LibretroPreset(val source: String, val linear: Boolean) {
    companion object {
        const val MAX_SOURCE = 65536
        private val part = Regex("[A-Za-z0-9._ -]+")
        private val directive = Regex("""^\s*#\s*(include|extension|version)""")

        fun parse(bytes: ByteArray): LibretroPreset {
            val text = bytes.decodeToString(throwOnInvalidSequence = true).removePrefix("\uFEFF")
            val keys = mutableSetOf<String>()
            var source: String? = null
            var linear = true
            for (line in text.lineSequence().map(String::trim)) {
                if (line.isEmpty() || line.startsWith("//")) continue
                if (line.startsWith('#')) {
                    require(!line.trimStart('#').trimStart().startsWith("reference")) { "Unsupported preset reference" }
                    continue
                }
                require('=' in line) { "Invalid preset line" }
                val key = line.substringBefore('=').trim()
                val value = line.substringAfter('=').trim().removeSurrounding("\"")
                require(keys.add(key)) { "Duplicate preset key: $key" }
                when (key) {
                    "shaders" -> require(value == "1") { "Only one pass is supported" }
                    "shader0" -> source = value
                    "filter_linear0" -> linear = value.toBooleanStrict()
                    "wrap_mode0" -> require(value == "clamp_to_edge")
                    "mipmap_input0" -> require(value == "false")
                    "scale_type0" -> require(value == "viewport")
                    else -> error("Unsupported preset option: $key")
                }
            }
            require("shaders" in keys && source != null && source.length <= 240 &&
                source.endsWith(".glsl", true) && source.split('/').all {
                    part.matches(it) && !it.endsWith(' ') && !it.endsWith('.')
                }) { "Expected shaders=1 and a local relative .glsl path" }
            return LibretroPreset(source, linear)
        }

        fun code(bytes: ByteArray): String {
            require(bytes.size <= MAX_SOURCE)
            // Some legacy packs contain non-UTF-8 comments. Keep the original file on disk.
            val s = bytes.decodeToString().removePrefix("\uFEFF")
                .removePrefix("#version 130\n").removePrefix("#version 130\r\n")
            require('\u0000' !in s && "VERTEX" in s && "FRAGMENT" in s &&
                "COMPAT_ATTRIBUTE vec4 VertexCoord;" in s && "COMPAT_ATTRIBUTE vec4 TexCoord;" in s &&
                s.lineSequence().none { directive.containsMatchIn(it) }
            ) { "Expected combined Libretro GLSL without includes, extensions or version" }
            return s
        }

        fun vertex(source: String, adapter: String): String {
            val body = source.replace("COMPAT_ATTRIBUTE vec4 VertexCoord;", "vec4 VertexCoord;")
                .replace("COMPAT_ATTRIBUTE vec4 TexCoord;", "vec4 TexCoord;")
                .replace("COMPAT_ATTRIBUTE vec4 COLOR;", "const vec4 COLOR = vec4(1.0);")
                .replace("uniform mat4 MVPMatrix;", "const mat4 MVPMatrix = mat4(1.0);")
            return "#define VERTEX 1\n#define main pocketVertex\n#line 1\n$body\n$adapter"
        }

        fun checkInputs(program: Int) {
            val count = IntArray(1)
            val size = IntArray(1)
            val type = IntArray(1)
            glGetProgramiv(program, GL_ACTIVE_ATTRIBUTES, count, 0)
            repeat(count[0]) {
                val name = glGetActiveAttrib(program, it, size, 0, type, 0)
                require(name == "gl_VertexID") { "Unsupported attribute: $name" }
            }
            glGetProgramiv(program, GL_ACTIVE_UNIFORMS, count, 0)
            var texture = false
            repeat(count[0]) {
                val name = glGetActiveUniform(program, it, size, 0, type, 0)
                val expected = when (name) {
                    "Texture" -> { texture = true; GL_SAMPLER_2D }
                    "InputSize", "TextureSize", "OutputSize", "u_origin", "u_dx", "u_dy" -> GL_FLOAT_VEC2
                    "FrameDirection" -> GL_INT
                    else -> error("Unsupported uniform: $name")
                }
                require(size[0] == 1 && type[0] == expected) { "Invalid uniform: $name" }
            }
            require(texture) { "Missing Texture sampler" }
        }
    }

    fun draw(program: Int, w: Int, h: Int, outW: Int, outH: Int) {
        glUniform2f(glGetUniformLocation(program, "InputSize"), w.toFloat(), h.toFloat())
        glUniform2f(glGetUniformLocation(program, "TextureSize"), w.toFloat(), h.toFloat())
        glUniform2f(glGetUniformLocation(program, "OutputSize"), outW.toFloat(), outH.toFloat())
        glUniform1i(glGetUniformLocation(program, "FrameDirection"), 1)
        if (!linear) filter(GL_NEAREST)
        glDrawArrays(GL_TRIANGLES, 0, 3)
        if (!linear) filter(GL_LINEAR)
    }

    private fun filter(mode: Int) {
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, mode)
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, mode)
    }
}
