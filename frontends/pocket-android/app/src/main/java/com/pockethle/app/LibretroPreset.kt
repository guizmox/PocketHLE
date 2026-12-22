package com.pockethle.app

import android.opengl.GLES30.*
import org.json.JSONObject

/** The shared Rust parser validates both the source list and the completed preset. */
internal data class LibretroPreset(
    val passes: List<Pass>,
    val parameters: List<Parameter>,
    val descriptor: String,
) {
    data class Pass(val source: String, val linear: Boolean, val scale: Int, val code: String,
                    val viewportX: Boolean, val viewportY: Boolean)
    data class Parameter(val id: String, val label: String, val default: Float,
                         val min: Float, val max: Float, val step: Float) {
        fun value(values: Map<String, Float>) = values[id]?.takeIf { it in min..max } ?: default
    }

    companion object {
        const val MAX_SOURCE = 65536
        const val MAX_PASSES = 4

        fun parse(bytes: ByteArray, name: String = "", sources: List<ByteArray> = emptyList()): LibretroPreset {
            val result = JSONObject(NativeBridge.shaderPreset(name, bytes, sources.toTypedArray()))
            require(!result.has("error")) { result.optString("error") }
            val passes = result.getJSONArray("passes")
            val params = result.getJSONArray("parameters")
            return LibretroPreset(
                List(passes.length()) { i ->
                    val pass = passes.getJSONObject(i)
                    Pass(pass.getString("source"), pass.getBoolean("linear"), pass.getInt("scale"), pass.getString("code"),
                        pass.getJSONArray("viewport").getBoolean(0), pass.getJSONArray("viewport").getBoolean(1))
                },
                List(params.length()) { i ->
                    val p = params.getJSONObject(i)
                    Parameter(p.getString("id"), p.getString("label"), p.getDouble("default").toFloat(),
                        p.getDouble("min").toFloat(), p.getDouble("max").toFloat(), p.getDouble("step").toFloat())
                },
                result.optString("descriptor")
            )
        }

        fun vertex(source: String, adapter: String): String {
            val body = source.replace("COMPAT_ATTRIBUTE vec4 VertexCoord;", "vec4 VertexCoord;")
                .replace("COMPAT_ATTRIBUTE vec4 TexCoord;", "vec4 TexCoord;")
                .replace("COMPAT_ATTRIBUTE vec4 COLOR;", "const vec4 COLOR = vec4(1.0);")
                .replace("uniform mat4 MVPMatrix;", "const mat4 MVPMatrix = mat4(1.0);")
            return "#define VERTEX 1\n#define PARAMETER_UNIFORM 1\n#define main pocketVertex\n#line 1\n$body\n$adapter"
        }

        fun checkInputs(program: Int, parameters: List<Parameter>) {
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
                    "OrigInputSize", "OrigTextureSize", "InputSize", "TextureSize", "OutputSize", "u_origin", "u_dx", "u_dy" -> GL_FLOAT_VEC2
                    "u_windowDepth" -> GL_SAMPLER_2D
                    "FrameDirection", "FrameCount" -> GL_INT
                    else -> if (parameters.any { p -> p.id == name }) GL_FLOAT else error("Unsupported uniform: $name")
                }
                require(size[0] == 1 && type[0] == expected) { "Invalid uniform: $name" }
            }
            require(texture) { "Missing Texture sampler" }
        }
    }

}
