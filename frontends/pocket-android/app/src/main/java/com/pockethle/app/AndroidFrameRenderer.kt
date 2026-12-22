package com.pockethle.app

import android.content.Context
import android.opengl.GLES30.*
import android.opengl.GLSurfaceView
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.widget.Toast
import java.nio.ByteBuffer
import javax.microedition.khronos.egl.EGLConfig
import javax.microedition.khronos.opengles.GL10

// Resuming reloads the same source into new objects. Slider values do not require a relink.
internal fun sameDisplayShader(a: ExternalShader.Effect?, b: ExternalShader.Effect?): Boolean =
    a != null && b != null && a.file == b.file && a.preset == b.preset && a.code == b.code

// Slider edits are copies of one selection. A selection that failed to link
// must not retry on every slider event, or change the fallback's uniforms.
internal fun sameTuningPreset(a: ExternalShader.Effect?, b: ExternalShader.Effect?): Boolean =
    a?.preset != null && b != null && a.preset === b.preset && a.file == b.file

/** Desktop shaders, including reference three-pass SMAA; filtering never alters guest geometry. */
internal class AndroidFrameRenderer(context: Context, private var filter: String, private val countFps: Boolean = false, private val pocketPc: Boolean = false, private val presentation: Long = 0, private val firstFrameDrawn: () -> Unit = {}, private val ready: () -> Unit = {}) : GLSurfaceView.Renderer {
    private var uploadKind = 0
    var sharedContextAvailable: () -> Boolean = { false }
    @Volatile private var stopped = false
    private var packedProgram = 0
    private var packedTexture = 0
    private var sharedProgram = 0
    private var sharedFbo = 0
    private var sharedFrame: GameActivity.FrameSnapshot? = null
    fun stopPresentation() { stopped = true }
    private val frameCounter = PresentedFrameCounter()
    val presentedFrameCount: Long get() = frameCounter.total
    private val app = context.applicationContext
    @Volatile private var pending: GameActivity.FrameSnapshot? = null
    @Volatile private var turn = 0
    private val transforms = arrayOf(
        floatArrayOf(0f,0f,1f,0f,0f,1f),
        floatArrayOf(0f,1f,0f,-1f,1f,0f),
        floatArrayOf(1f,1f,-1f,0f,0f,-1f),
        floatArrayOf(1f,0f,0f,1f,-1f,0f),
    )
    @Volatile var controllerFullscreen = false
    private val uploadBuffer = FrameUploadBuffer()
    private var uploaded: GameActivity.FrameSnapshot? = null
    private var texture = 0
    private class Display(val program: Int) {
        val origin = glGetUniformLocation(program, "u_origin")
        val dx = glGetUniformLocation(program, "u_dx")
        val dy = glGetUniformLocation(program, "u_dy")
        val frame = glGetUniformLocation(program, "u_frame")
        val size = glGetUniformLocation(program, "u_size")
        val filter = glGetUniformLocation(program, "u_filter")
        val depth = glGetUniformLocation(program, "u_windowDepth")
    }

    private var base: Display? = null
    private class Compiled(val source: ExternalShader.Effect, val display: Display?, val chain: ShaderChain?) {
        val needsDepth = chain?.needsDepth ?: (checkNotNull(display).depth >= 0)
        fun release(sharedOnly: Boolean = false) {
            display?.let { glDeleteProgram(it.program) }
            chain?.release(sharedOnly)
        }
    }
    // Set on the GL thread for temporary comparison, keeping compiled programs alive.
    var bypassShader = false
        set(value) { field = value && (pendingSource != null || loadedShader != null) }
    private var active: Compiled? = null
    private var prepared: Compiled? = null
    private var loadedShader: ExternalShader.Effect? = null
    private var pendingSource: ExternalShader.Effect? = null

    private var vao = 0
    private var textureW = 0
    private var textureH = 0
    private var viewW = 1
    private var viewH = 1
    private var smaa: Smaa? = null
    private var smaaFailed = false
    private var filtered = 0
    private var failed = false
    private var drewFirstFrame = false
    fun submit(frame: GameActivity.FrameSnapshot) { pending = frame }
    fun setRotationDegrees(degrees: Int) { turn = ((degrees % 360)+360)%360 }
    /** Called on the GL thread; invalidate uploads when changing xBRZ or SMAA. */
    fun setFilter(value: String) {
        if (filter == value) return
        filter = value
        uploaded = null
        updateFilters()
    }

    private fun updateFilters() {
        if (presentation != 0L) {
            NativeBridge.nativePresentationFilters(presentation, filter == "xbrz", active?.needsDepth == true)
        }
    }

    // queueEvent may run before a surface exists. Link only in onDrawFrame.
    fun selectShader(source: ExternalShader.Effect?) {
        if (!sameDisplayShader(pendingSource ?: loadedShader, source)) bypassShader = false
        pendingSource = source
        if (source == null) loadedShader = null
    }

    fun tuneShader(effect: ExternalShader.Effect, original: Boolean) {
        if (!sameTuningPreset(pendingSource ?: loadedShader, effect)) return
        bypassShader = original
        if (pendingSource != null) {
            pendingSource = effect
        } else {
            loadedShader = effect
            active?.chain?.pendingValues = effect.values
        }
    }

    private fun reportFailure(message: String) {
        Handler(Looper.getMainLooper()).post {
            Toast.makeText(app, message, Toast.LENGTH_LONG).show()
        }
    }

    private fun rejected(e: Exception) {
        bypassShader = false
        Log.w("PocketHLE", "Shader rejected", e)
        reportFailure("Shader rejected: ${e.message?.take(120)}")
    }

    private fun prepareExternal() {
        val candidate = pendingSource ?: loadedShader ?: return
        if (active != null && sameDisplayShader(loadedShader, candidate)) {
            active?.chain?.pendingValues = candidate.values
            loadedShader = candidate
            pendingSource = null
            return
        }
        try {
            val preset = candidate.preset
            prepared = if (preset == null) {
                val fragment = "#define POCKET_EXTERNAL 1\n" + asset("reconstruction.frag") +
                    "\n#line 1\n" + candidate.code + "\n"
                Compiled(candidate, Display(compileProgram(asset("reconstruction.vert"), fragment)), null)
            } else {
                val chain = ShaderChain(preset, candidate.values)
                try {
                    chain.compile(asset("libretro.vert"), ::compileProgram)
                    Compiled(candidate, null, chain)
                } catch (e: Exception) {
                    chain.release()
                    throw e
                }
            }
            pendingSource = candidate
        } catch (e: Exception) {
            pendingSource = null
            if (active == null && candidate == loadedShader) loadedShader = null
            rejected(e)
        }
    }

    // Only the converted frame knows its actual texture size (including xBRZ).
    private fun commitExternal(outW: Int, outH: Int) {
        prepared?.let { candidate ->
            try {
                candidate.chain?.resize(textureW, textureH, outW, outH)
                active?.release()
                active = candidate
                updateFilters()
                loadedShader = pendingSource
            } catch (e: Exception) {
                candidate.release()
                if (active == null && pendingSource == loadedShader) loadedShader = null
                rejected(e)
            }
            prepared = null
            pendingSource = null
        }
        try {
            active?.chain?.resize(textureW, textureH, outW, outH)
        } catch (e: Exception) {
            active?.release()
            active = null
            loadedShader = null
            updateFilters()
            rejected(e)
        }
    }

    override fun onSurfaceCreated(gl: GL10?, config: EGLConfig?) {
        failed = false; uploaded = null; textureW = 0; textureH = 0
        // Context recreation destroys old GL names; do not try to delete them in the new context.
        smaa = null
        smaaFailed = false
        active = null
        base = null
        prepared = null
        sharedProgram=0;sharedFbo=0;sharedFrame=null;packedProgram=0;packedTexture=0
        uploadKind=0
        try {
            base = Display(compileProgram(asset("reconstruction.vert"), asset("reconstruction.frag")))
            val names = IntArray(1); glGenVertexArrays(1,names,0); vao=names[0]; glBindVertexArray(vao)
            texture = createTexture(1,1,GL_RGBA8,GL_RGBA,null)
            runCatching { compileProgram(asset("reconstruction.vert"), NativeBridge.nativeRgb565DisplayShader()) }
                .onSuccess { packedProgram=it }
                .onFailure { Log.w("PocketHLE","RGB565 conversion uses CPU fallback: shader unavailable",it) }
            if (sharedContextAvailable()) {
                runCatching { compileProgram(asset("reconstruction.vert"), NativeBridge.nativeSharedDisplayShader()) }
                    .onSuccess { sharedProgram=it;NativeBridge.nativeAttachPresentation(presentation,filter=="xbrz") }
                    .onFailure { Log.w("PocketHLE","PRESENTATION=CPU_UPLOAD reason=shared_conversion_shader",it) }
            }
            prepareSmaa()
        } catch (e: Exception) { fail(e) } finally { ready() }
    }
    override fun onSurfaceChanged(gl: GL10?, width: Int, height: Int) { viewW=width;viewH=height }
    override fun onDrawFrame(gl: GL10?) {
        if (stopped || failed) return
        val frame = pending ?: return
        // Compile before acquiring the shared texture through JNI.
        prepareSmaa()
        // A shared frame can be unavailable after compilation. A later selection
        // supersedes that candidate even if it has never reached renderFrame.
        if (prepared != null && prepared?.source !== pendingSource) {
            if (sameTuningPreset(prepared?.source, pendingSource)) {
                prepared?.chain?.pendingValues = pendingSource?.values
            } else {
                prepared?.release()
                prepared = null
            }
        }
        if (loadedShader == null && active != null) {
            active?.release()
            active = null
            updateFilters()
        }
        if (prepared == null && (pendingSource != null || (loadedShader != null && active == null))) prepareExternal()
        if (frame.sharedToken != 0L) {
            val drawn = NativeBridge.nativeDrawPresentation(presentation,this)
            if (!drawn) uploaded?.let { renderFrame(it) }
        } else renderFrame(frame)
    }
    /** Called synchronously within SharedFrame.with_textures; never retain either GL name. */
    @androidx.annotation.Keep
    fun drawSharedTexture(source: Int, depth: Int, w: Int, h: Int, tw: Int, th: Int, backlight: Int, token: Long, rgb565: Boolean) {
        var frame = sharedFrame
        if (frame == null || frame.sharedToken != token) {
            frame = GameActivity.FrameSnapshot(w,h,ByteArray(0),0,tw,th,token)
            sharedFrame = frame
        }
        renderFrame(frame,source,backlight,rgb565,depth)
    }
    private fun renderFrame(frame: GameActivity.FrameSnapshot, sharedTexture: Int = 0, backlight: Int = 11, sharedRgb565: Boolean = false, depth: Int = 0) {
        glBindFramebuffer(GL_FRAMEBUFFER,0);glViewport(0,0,viewW,viewH)
        glDisable(GL_SCISSOR_TEST);glDisable(GL_BLEND);glDisable(GL_DEPTH_TEST)
        glClearColor(0f,0f,0f,1f);glClear(GL_COLOR_BUFFER_BIT)
        var depthBound = false
        try {
            glBindVertexArray(vao)
            if (uploaded !== frame) {
                if (sharedTexture != 0) {
                    convertSharedTexture(sharedTexture,frame.textureWidth,frame.textureHeight,backlight,sharedRgb565)
                } else {
                    val packed = frame.rgb565 && packedProgram!=0 && filter!="xbrz"
                    val width = frame.textureWidth
                    val height = frame.textureHeight
                    val scale = if (filter == "xbrz") 3 else 1
                    val uploadW = width * scale
                    val uploadH = height * scale
                    val pixels = if (packed || (!frame.rgb565 && scale == 1)) {
                        val length = width * height * (if (packed) 2 else 4)
                        uploadBuffer.stage(frame.rgba, frame.rgbaOffset, length)
                    } else {
                        val rgba = if (frame.rgb565) {
                            expandRgb565(frame.rgba, frame.rgbaOffset, width, height, frame.backlight)
                        } else {
                            frame.rgba.copyOfRange(frame.rgbaOffset, frame.rgbaOffset + width * height * 4)
                        }
                        val output = if (scale == 1) rgba else
                            NativeBridge.upscaleXbrz(rgba, width, height) ?: error("xBRZ failed")
                        uploadBuffer.stage(output)
                    }
                    if (packed) {
                        try { uploadRgb565(pixels,uploadW,uploadH,frame.backlight) }
                        catch(e:Exception) {
                            Log.w("PocketHLE","RGB565 conversion uses CPU fallback after upload failure",e)
                            glDeleteProgram(packedProgram);packedProgram=0
                            if(packedTexture!=0) glDeleteTextures(1,intArrayOf(packedTexture),0)
                            packedTexture=0
                            val rgba=expandRgb565(frame.rgba,frame.rgbaOffset,frame.textureWidth,frame.textureHeight,frame.backlight)
                            uploadRgba(uploadBuffer.stage(rgba),uploadW,uploadH)
                        }
                    } else uploadRgba(pixels,uploadW,uploadH)
                    val kind=if(packed && packedProgram!=0) 1 else if(frame.rgb565) 2 else 3
                    if(uploadKind!=kind) {
                        Log.i("PocketHLE",if(kind==1) "PRESENTATION=CPU_UPLOAD format=RGB565 conversion=GPU" else if(kind==2) "PRESENTATION=CPU_UPLOAD format=RGBA8 conversion=CPU" else "PRESENTATION=CPU_UPLOAD format=RGBA8 conversion=prepared")
                        uploadKind=kind
                    }
                    if (presentation != 0L) NativeBridge.nativeReleasePresentationFrame(presentation)
                }
                filtered = if (usingSmaa) try {
                    smaa?.process(texture, textureW, textureH, filter == "smaa_soft") ?: texture
                } catch (e: Exception) {
                    disableSmaa(e)
                    texture
                } else texture
                uploaded=frame
            }
            glBindFramebuffer(GL_FRAMEBUFFER,0)
            val rotation = turn
            val rect = renderedDisplayRect(viewW,viewH,frame.width,frame.height,
                frame.presentationWidth,frame.presentationHeight,rotation,pocketPc,controllerFullscreen)
            val drawnW=rect.width;val drawnH=rect.height
            val x=rect.left;val y=viewH-rect.top-drawnH
            glActiveTexture(GL_TEXTURE0)
            if (rotation == 90 || rotation == 270) commitExternal(drawnH, drawnW) else commitExternal(drawnW, drawnH)
            val uv = transforms[rotation / 90]
            val selected = active?.takeUnless { bypassShader || (it.needsDepth && (depth == 0 || filter == "xbrz")) }
            depthBound = selected?.needsDepth == true
            if (depthBound) {
                glActiveTexture(GL_TEXTURE1)
                glBindTexture(GL_TEXTURE_2D, depth)
                glActiveTexture(GL_TEXTURE0)
            }
            val chain = selected?.chain
            if (chain != null) {
                chain.draw(filtered, textureW, textureH, x, y, drawnW, drawnH, uv, frame)
            } else {
                val display = checkNotNull(selected?.display ?: base)
                glViewport(x, y, drawnW, drawnH)
                glUseProgram(display.program)
                glBindTexture(GL_TEXTURE_2D, filtered)
                glUniform2f(display.origin, uv[0], uv[1])
                glUniform2f(display.dx, uv[2], uv[3])
                glUniform2f(display.dy, uv[4], uv[5])
                glUniform1i(display.frame,0)
                glUniform2f(display.size,textureW.toFloat(),textureH.toFloat())
                val mode = when(filter) { "none","nearest" -> 0; "bilinear","xbrz","smaa_soft" -> 1; "bicubic" -> 2; "lanczos" -> 4; else -> 3 }
                glUniform1i(display.filter,mode)
                if (depthBound) glUniform1i(display.depth, 1)
                glDrawArrays(GL_TRIANGLES,0,3)
            }
            if (countFps) frameCounter.presented(frame)
            if (!drewFirstFrame) {
                drewFirstFrame = true
                firstFrameDrawn()
            }
        } catch (e: Exception) {
            if (sharedTexture != 0) { uploaded=null; throw e }
            fail(e)
        } finally {
            if (depthBound) {
                glActiveTexture(GL_TEXTURE1)
                glBindTexture(GL_TEXTURE_2D, 0)
                glActiveTexture(GL_TEXTURE0)
            }
        }
    }
    private fun convertSharedTexture(source:Int,w:Int,h:Int,backlight:Int,rgb565:Boolean) {
        check(source != texture && glIsTexture(source)) { "Shared texture is not visible in the consumer context" }
        bindConversionTarget(w,h)
        glViewport(0,0,w,h);glUseProgram(sharedProgram)
        glActiveTexture(GL_TEXTURE0);glBindTexture(GL_TEXTURE_2D,source)
        glUniform1i(glGetUniformLocation(sharedProgram,"u_source"),0)
        glUniform2f(glGetUniformLocation(sharedProgram,"u_size"),w.toFloat(),h.toFloat())
        glUniform1i(glGetUniformLocation(sharedProgram,"u_backlight"),backlight)
        glUniform1i(glGetUniformLocation(sharedProgram,"u_rgb565"),if(rgb565) 1 else 0)
        glDrawArrays(GL_TRIANGLES,0,3)
    }
    private fun bindConversionTarget(w:Int,h:Int) {
        if (textureW!=w || textureH!=h) {
            glActiveTexture(GL_TEXTURE0)
            glBindTexture(GL_TEXTURE_2D,texture)
            glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA8,w,h,0,GL_RGBA,GL_UNSIGNED_BYTE,null)
            textureW=w;textureH=h
        }
        if(sharedFbo==0) { val ids=IntArray(1);glGenFramebuffers(1,ids,0);sharedFbo=ids[0] }
        glBindFramebuffer(GL_FRAMEBUFFER,sharedFbo)
        glFramebufferTexture2D(GL_FRAMEBUFFER,GL_COLOR_ATTACHMENT0,GL_TEXTURE_2D,texture,0)
        check(glCheckFramebufferStatus(GL_FRAMEBUFFER)==GL_FRAMEBUFFER_COMPLETE) { "Shared conversion framebuffer incomplete" }
    }
    private fun uploadRgba(pixels:ByteBuffer,w:Int,h:Int) {
        textureW=w;textureH=h
        glActiveTexture(GL_TEXTURE0);glBindTexture(GL_TEXTURE_2D,texture)
        glPixelStorei(GL_UNPACK_ALIGNMENT,1)
        glTexImage2D(GL_TEXTURE_2D,0,GL_RGBA8,w,h,0,GL_RGBA,GL_UNSIGNED_BYTE,pixels)
    }
    private fun uploadRgb565(pixels:ByteBuffer,w:Int,h:Int,backlight:Int) {
        glActiveTexture(GL_TEXTURE0)
        if(packedTexture==0) {
            val names=IntArray(1);glGenTextures(1,names,0);packedTexture=names[0]
            glBindTexture(GL_TEXTURE_2D,packedTexture)
            for(param in listOf(GL_TEXTURE_MIN_FILTER,GL_TEXTURE_MAG_FILTER)) glTexParameteri(GL_TEXTURE_2D,param,GL_NEAREST)
            for(param in listOf(GL_TEXTURE_WRAP_S,GL_TEXTURE_WRAP_T)) glTexParameteri(GL_TEXTURE_2D,param,GL_CLAMP_TO_EDGE)
        } else glBindTexture(GL_TEXTURE_2D,packedTexture)
        glPixelStorei(GL_UNPACK_ALIGNMENT,1)
        glTexImage2D(GL_TEXTURE_2D,0,GL_R16UI,w,h,0,GL_RED_INTEGER,GL_UNSIGNED_SHORT,pixels)
        check(glGetError()==GL_NO_ERROR) { "Integer RGB565 upload failed" }
        bindConversionTarget(w,h)
        glViewport(0,0,w,h);glUseProgram(packedProgram)
        glActiveTexture(GL_TEXTURE0);glBindTexture(GL_TEXTURE_2D,packedTexture)
        glUniform1i(glGetUniformLocation(packedProgram,"u_source"),0)
        glUniform1i(glGetUniformLocation(packedProgram,"u_backlight"),backlight)
        glDrawArrays(GL_TRIANGLES,0,3)
    }
    /** Root is current and shares the old UI namespace; never delete its local FBO/VAO names. */
    fun releaseSharedObjects() {
        if(texture!=0) glDeleteTextures(1,intArrayOf(texture),0)
        base?.let { glDeleteProgram(it.program) }
        active?.release(sharedOnly = true)
        prepared?.release(sharedOnly = true)
        active = null
        prepared = null
        if(sharedProgram!=0) glDeleteProgram(sharedProgram)
        if(packedProgram!=0) glDeleteProgram(packedProgram)
        if(packedTexture!=0) glDeleteTextures(1,intArrayOf(packedTexture),0)
        uploadBuffer.release()
        smaa?.release(sharedOnly = true)
        texture=0;base=null;sharedProgram=0;packedProgram=0;packedTexture=0;smaa=null;uploaded=null
    }
    private fun fail(e: Exception) {
        failed=true;Log.e("PocketHLE","Android presentation failed ($filter)",e)
        reportFailure("Rendering failed ($filter): ${e.message}")
    }
    private fun asset(name: String) = app.assets.open("shaders/$name").bufferedReader().use { it.readText() }
    private fun direct(bytes: ByteArray) = ByteBuffer.allocateDirect(bytes.size).apply { put(bytes);position(0) }
    private fun compileProgram(vertex: String, fragment: String): Int {
        val prefix="#version 300 es\nprecision highp float;\nprecision highp int;\n"
        fun shader(type: Int, source: String): Int {
            val id=glCreateShader(type);glShaderSource(id,prefix+source);glCompileShader(id)
            val status=IntArray(1);glGetShaderiv(id,GL_COMPILE_STATUS,status,0)
            if (status[0]==0) { val message=glGetShaderInfoLog(id);glDeleteShader(id);error(message) }
            return id
        }
        val vs=shader(GL_VERTEX_SHADER,vertex)
        val fs=try { shader(GL_FRAGMENT_SHADER,fragment) } catch (e: Exception) { glDeleteShader(vs);throw e }
        val id=glCreateProgram();glAttachShader(id,vs);glAttachShader(id,fs);glLinkProgram(id)
        glDeleteShader(vs);glDeleteShader(fs)
        val status=IntArray(1);glGetProgramiv(id,GL_LINK_STATUS,status,0)
        if(status[0]==0) { val message=glGetProgramInfoLog(id);glDeleteProgram(id);error(message) }
        return id
    }
    private fun createTexture(w: Int,h: Int,internal: Int,format: Int,bytes: ByteArray?): Int {
        val names=IntArray(1);glGenTextures(1,names,0);glBindTexture(GL_TEXTURE_2D,names[0])
        glPixelStorei(GL_UNPACK_ALIGNMENT,1)
        glTexImage2D(GL_TEXTURE_2D,0,internal,w,h,0,format,GL_UNSIGNED_BYTE,bytes?.let { direct(it) })
        for (param in listOf(GL_TEXTURE_MIN_FILTER,GL_TEXTURE_MAG_FILTER)) glTexParameteri(GL_TEXTURE_2D,param,GL_LINEAR)
        for (param in listOf(GL_TEXTURE_WRAP_S,GL_TEXTURE_WRAP_T)) glTexParameteri(GL_TEXTURE_2D,param,GL_CLAMP_TO_EDGE)
        return names[0]
    }
    private val usingSmaa get() = filter == "smaa" || filter == "smaa_soft"

    private fun prepareSmaa() {
        if (smaa != null || smaaFailed || !usingSmaa) return
        val instance = Smaa()
        smaa = instance
        try {
            instance.prepare()
        } catch (e: Exception) {
            disableSmaa(e)
        }
    }

    // Keep the frame and any display shader. Retry only after context recreation.
    private fun disableSmaa(error: Exception) {
        smaaFailed = true
        smaa?.release()
        smaa = null
        Log.w("PocketHLE", "SMAA unavailable, using reconstruction", error)
    }

    private inner class Smaa {
        private val programs = IntArray(3)
        private var area = 0
        private var search = 0
        fun prepare() {
            val header="uniform vec4 u_metrics;\nuniform float u_threshold;\n#define SMAA_RT_METRICS u_metrics\n#define SMAA_GLSL_3 1\n#define SMAA_MAX_SEARCH_STEPS 16\n#define SMAA_MAX_SEARCH_STEPS_DIAG 8\n#define SMAA_CORNER_ROUNDING 25\n#define SMAA_THRESHOLD u_threshold\n"
            val vertex = asset("reconstruction.vert")
            val common = header + asset("smaa/SMAA.glsl") + "\n"
            listOf("edges.frag", "weights.frag", "blend.frag").forEachIndexed { i, file ->
                programs[i] = compileProgram(vertex, common + asset("smaa/$file"))
            }
            area = createTexture(160,560,GL_RG8,GL_RG,app.assets.open("shaders/smaa/AreaTex.bin").use { it.readBytes() })
            search = createTexture(64,16,GL_R8,GL_RED,app.assets.open("shaders/smaa/SearchTex.bin").use { it.readBytes() })
            check(glGetError() == GL_NO_ERROR && area != 0 && search != 0) { "SMAA lookup texture creation failed" }
        }
        private val targets=IntArray(3)
        private val fbos=IntArray(3)
        private var width=0
        private var height=0
        fun release(sharedOnly: Boolean = false) {
            programs.forEach { if (it != 0) glDeleteProgram(it) }
            glDeleteTextures(2,intArrayOf(area,search),0)
            glDeleteTextures(targets.size,targets,0)
            if (!sharedOnly) glDeleteFramebuffers(fbos.size, fbos, 0)
        }
        private fun bind(program: Int, unit: Int, name: String, texture: Int) {
            glActiveTexture(GL_TEXTURE0 + unit)
            glBindTexture(GL_TEXTURE_2D, texture)
            glUniform1i(glGetUniformLocation(program, name), unit)
        }
        fun process(input: Int,w: Int,h: Int,soft: Boolean): Int {
            if(width != w || height != h) {
                if(width != 0) {
                    glDeleteTextures(3,targets,0)
                    glDeleteFramebuffers(3,fbos,0)
                    targets.fill(0)
                }
                glGenFramebuffers(3,fbos,0)
                for(i in 0..2) {
                    targets[i]=createTexture(w,h,GL_RGBA8,GL_RGBA,null)
                    glBindFramebuffer(GL_FRAMEBUFFER,fbos[i]);glFramebufferTexture2D(GL_FRAMEBUFFER,GL_COLOR_ATTACHMENT0,GL_TEXTURE_2D,targets[i],0)
                    check(glGetError() == GL_NO_ERROR && fbos[i] != 0 && targets[i] != 0 &&
                        glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE) { "SMAA framebuffer incomplete" }
                }
                width=w;height=h
            }
            for(i in 0..2) {
                glBindFramebuffer(GL_FRAMEBUFFER,fbos[i]);glViewport(0,0,w,h);glClearColor(0f,0f,0f,0f);glClear(GL_COLOR_BUFFER_BIT)
                val p=programs[i];glUseProgram(p)
                glUniform4f(glGetUniformLocation(p,"u_metrics"),1f/w,1f/h,w.toFloat(),h.toFloat())
                glUniform1f(glGetUniformLocation(p,"u_threshold"),if(soft) .05f else .1f)
                when (i) {
                    0 -> bind(p, 0, "u_color", input)
                    1 -> {
                        bind(p, 0, "u_edges", targets[0])
                        bind(p, 1, "u_area", area)
                        bind(p, 2, "u_search", search)
                    }
                    else -> {
                        bind(p, 0, "u_color", input)
                        bind(p, 1, "u_blend", targets[1])
                    }
                }
                glDrawArrays(GL_TRIANGLES,0,3)
            }
            return targets[2]
        }
    }
}
