package com.pockethle.app

import android.opengl.GLES30.*

/** Owned by one presentation context. No guest GL names are retained. */
internal class ShaderChain(private val preset: LibretroPreset, values: Map<String, Float>) {
    // All passes retain their uniforms until a new selection or a context rebuild.
    var pendingValues: Map<String, Float>? = values

    private class Locations(program: Int, params: List<LibretroPreset.Parameter>) {
        val frameCount = glGetUniformLocation(program, "FrameCount")
        val origin = glGetUniformLocation(program, "u_origin")
        val dx = glGetUniformLocation(program, "u_dx")
        val dy = glGetUniformLocation(program, "u_dy")
        val originalInput = glGetUniformLocation(program, "OrigInputSize")
        val originalTexture = glGetUniformLocation(program, "OrigTextureSize")
        val input = glGetUniformLocation(program, "InputSize")
        val texture = glGetUniformLocation(program, "TextureSize")
        val output = glGetUniformLocation(program, "OutputSize")
        val parameters = IntArray(params.size) { glGetUniformLocation(program, params[it].id) }
    }
    var needsDepth = false
        private set
    private var counter: PresentedFrameCounter? = null
    private val locations = mutableListOf<Locations>()
    private val programs = IntArray(preset.passes.size)
    private val textures = IntArray(programs.size - 1)
    private val targets = IntArray(textures.size)
    private val widths = IntArray(textures.size)
    private val heights = IntArray(textures.size)
    private val intermediateUV = floatArrayOf(0f, 1f, 1f, 0f, 0f, -1f)
    private var inputW = 0
    private var inputH = 0
    private var outputW = 0
    private var outputH = 0

    fun compile(adapter: String, link: (String, String) -> Int) {
        preset.passes.forEachIndexed { index, pass ->
            val vertex = LibretroPreset.vertex(pass.code, adapter)
            val fragment = "#define FRAGMENT 1\n#define PARAMETER_UNIFORM 1\n#line 1\n${pass.code}\n"
            programs[index] = link(vertex, fragment)
            val program = programs[index]
            LibretroPreset.checkInputs(program, preset.parameters)
            val loc = Locations(program, preset.parameters)
            locations.add(loc)
            if (loc.frameCount >= 0 && counter == null) counter = PresentedFrameCounter()
            glUseProgram(program)
            glUniform1i(glGetUniformLocation(program, "FrameDirection"), 1)
            val depth = glGetUniformLocation(program, "u_windowDepth")
            if (depth >= 0) {
                glUniform1i(depth, 1)
                needsDepth = true
            }
            glUseProgram(0)
        }
    }

    fun resize(w: Int, h: Int, outW: Int, outH: Int) {
        if (targets.isEmpty() || (inputW == w && inputH == h && outputW == outW && outputH == outH)) return
        val limit = IntArray(1)
        glGetIntegerv(GL_MAX_TEXTURE_SIZE, limit, 0)
        var remaining = 64L * 1024 * 1024
        var changed = false
        var width = w.toLong()
        var height = h.toLong()
        for (i in targets.indices) {
            val pass = preset.passes[i]
            width = (if (pass.viewportX) outW.toLong() else width) * pass.scale
            height = (if (pass.viewportY) outH.toLong() else height) * pass.scale
            require(width in 1..limit[0].toLong() && height in 1..limit[0].toLong()) { "Shader texture exceeds GPU limit" }
            remaining -= 4L * width * height
            require(remaining >= 0) { "Shader targets exceed 64 MiB" }
            if (widths[i] != width.toInt() || heights[i] != height.toInt()) changed = true
            widths[i] = width.toInt()
            heights[i] = height.toInt()
        }
        inputW = w
        inputH = h
        outputW = outW
        outputH = outH
        if (!changed) return
        if (textures.first() == 0) {
            glGenTextures(textures.size, textures, 0)
            glGenFramebuffers(targets.size, targets, 0)
        }
        try {
            for (i in targets.indices) {
                check(textures[i] != 0 && targets[i] != 0) { "Shader image creation failed" }
                glBindTexture(GL_TEXTURE_2D, textures[i])
                glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, widths[i], heights[i], 0, GL_RGBA, GL_UNSIGNED_BYTE, null)
                filter(GL_LINEAR)
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE)
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE)
                glBindFramebuffer(GL_DRAW_FRAMEBUFFER, targets[i])
                glFramebufferTexture2D(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, textures[i], 0)
                check(glGetError() == GL_NO_ERROR && glCheckFramebufferStatus(GL_DRAW_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE) {
                    "Cannot allocate intermediate RGBA8 image"
                }
            }
        } finally {
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0)
        }
    }

    fun draw(texture: Int, w: Int, h: Int, x: Int, y: Int, outW: Int, outH: Int,
             uv: FloatArray, frame: GameActivity.FrameSnapshot) {
        val values = pendingValues
        counter?.presented(frame)
        var width = w
        var height = h
        var source = texture
        val rotated = uv[2] == 0f
        val dither = targets.isNotEmpty() && glIsEnabled(GL_DITHER)
        if (dither) glDisable(GL_DITHER)
        for (i in programs.indices) {
            val program = programs[i]
            val last = i == programs.lastIndex
            if (last) {
                if (dither) glEnable(GL_DITHER)
                glBindFramebuffer(GL_DRAW_FRAMEBUFFER, 0)
                glViewport(x, y, outW, outH)
            } else {
                glBindFramebuffer(GL_DRAW_FRAMEBUFFER, targets[i])
                glViewport(0, 0, widths[i], heights[i])
            }
            val resultW = if (!last) widths[i] else if (rotated) outH else outW
            val resultH = if (!last) heights[i] else if (rotated) outW else outH
            glUseProgram(program)
            glBindTexture(GL_TEXTURE_2D, source)
            val loc = locations[i]
            if (loc.frameCount >= 0) {
                val index = (checkNotNull(counter).total - 1).toInt() and Int.MAX_VALUE
                glUniform1i(loc.frameCount, index)
            }
            val coords = if (last) uv else intermediateUV
            glUniform2f(loc.origin, coords[0], coords[1])
            glUniform2f(loc.dx, coords[2], coords[3])
            glUniform2f(loc.dy, coords[4], coords[5])
            if (loc.originalInput >= 0) glUniform2f(loc.originalInput, w.toFloat(), h.toFloat())
            if (loc.originalTexture >= 0) glUniform2f(loc.originalTexture, w.toFloat(), h.toFloat())
            glUniform2f(loc.input, width.toFloat(), height.toFloat())
            glUniform2f(loc.texture, width.toFloat(), height.toFloat())
            glUniform2f(loc.output, resultW.toFloat(), resultH.toFloat())
            if (values != null) for (j in loc.parameters.indices) {
                if (loc.parameters[j] >= 0) glUniform1f(loc.parameters[j], preset.parameters[j].value(values))
            }
            val linear = preset.passes[i].linear
            if (!linear) filter(GL_NEAREST)
            glDrawArrays(GL_TRIANGLES, 0, 3)
            if (!linear) filter(GL_LINEAR)
            if (!last) {
                source = textures[i]
                width = resultW
                height = resultH
            }
        }
        pendingValues = null
    }

    fun release(sharedOnly: Boolean = false) {
        for (program in programs) if (program != 0) glDeleteProgram(program)
        if (textures.isNotEmpty()) {
            glDeleteTextures(textures.size, textures, 0)
            if (!sharedOnly) glDeleteFramebuffers(targets.size, targets, 0)
        }
    }

    private fun filter(mode: Int) {
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, mode)
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, mode)
    }
}
