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
    @Volatile var controllerFullscreen = false
    private val uploadBuffer = FrameUploadBuffer()
    private var uploaded: GameActivity.FrameSnapshot? = null
    private var texture = 0
    private var program = 0
    @Volatile var grayscale = false
        private set
    private var grayscaleProgram = 0
    private var externalProgram = 0
    @Volatile var loadedShader: ExternalShader.Effect? = null
        private set
    private var pendingSource: ExternalShader.Effect? = null
    private var externalEnabled = false

    private var vao = 0
    private var textureW = 0
    private var textureH = 0
    private var viewW = 1
    private var viewH = 1
    private var smaa: Smaa? = null
    private var filtered = 0
    private var failed = false
    private var drewFirstFrame = false
    fun submit(frame: GameActivity.FrameSnapshot) { pending = frame }
    fun setRotationDegrees(degrees: Int) { turn = ((degrees % 360)+360)%360 }
    /** Called on the GL thread; invalidate uploads when changing xBRZ or SMAA. */
    fun setFilter(value: String) {
        filter = value
        uploaded = null
        NativeBridge.nativePresentationCpuFilter(presentation, filter == "xbrz")
    }

    /** GL thread only. Keep the uploaded frame and any cached SMAA result. */
    fun toggleGrayscale() {
        pendingSource = null
        externalEnabled = false
        grayscale = !grayscale
    }

    // queueEvent may run before a surface exists. Link only in onDrawFrame.
    fun selectShader(source: ExternalShader.Effect?) {
        pendingSource = source
        if (source == null) {
            externalEnabled = false
            grayscale = false
        }
    }

    fun forgetShader(effect: ExternalShader.Effect) {
        if (loadedShader !== effect) return
        loadedShader = null
        if (externalEnabled) {
            externalEnabled = false
            Handler(Looper.getMainLooper()).post {
                Toast.makeText(app, "Shader unavailable. Restored the selected filter.", Toast.LENGTH_LONG).show()
            }
        }
    }

    private fun prepareExternal() {
        val candidate = pendingSource ?: loadedShader ?: return
        pendingSource = null
        try {
            if (externalProgram == 0 || candidate != loadedShader) {
                val fragment = "#define POCKET_EXTERNAL 1\n" + asset("reconstruction.frag") +
                    "\n#line 1\n" + candidate.code + "\n"
                val next = compileProgram(asset("reconstruction.vert"), fragment)
                if (externalProgram != 0) glDeleteProgram(externalProgram)
                externalProgram = next
                loadedShader = candidate
            }
            grayscale = false
            externalEnabled = true
        } catch (e: Exception) {
            Log.w("PocketHLE", "Shader rejected", e)
            Handler(Looper.getMainLooper()).post {
                Toast.makeText(app, "Shader rejected: ${e.message?.take(120)}", Toast.LENGTH_LONG).show()
            }
            if (externalProgram == 0 && candidate == loadedShader) externalEnabled = false
        }
    }

    private fun prepareGrayscale() {
        try {
            grayscaleProgram = compileProgram(
                asset("reconstruction.vert"),
                "#define POCKET_GRAYSCALE 1\n" + asset("reconstruction.frag")
            )
        } catch (e: Exception) {
            grayscale = false
            Log.w("PocketHLE", "Grayscale unavailable, keeping color", e)
            Handler(Looper.getMainLooper()).post {
                Toast.makeText(app, "Grayscale unavailable", Toast.LENGTH_SHORT).show()
            }
        }
    }

    override fun onSurfaceCreated(gl: GL10?, config: EGLConfig?) {
        failed = false; uploaded = null; textureW = 0; textureH = 0
        // Context recreation destroys old GL names; do not try to delete them in the new context.
        smaa = null
        externalProgram = 0
        grayscaleProgram = 0
        sharedProgram=0;sharedFbo=0;sharedFrame=null;packedProgram=0;packedTexture=0
        uploadKind=0
        try {
            program = compileProgram(asset("reconstruction.vert"), asset("reconstruction.frag"))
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
            if (filter == "smaa" || filter == "smaa_soft") smaa = Smaa()
        } catch (e: Exception) { fail(e) } finally { ready() }
    }
    override fun onSurfaceChanged(gl: GL10?, width: Int, height: Int) { viewW=width;viewH=height }
    override fun onDrawFrame(gl: GL10?) {
        if (stopped || failed) return
        val frame = pending ?: return
        // Compile before acquiring the shared texture through JNI.
        if (loadedShader == null && externalProgram != 0) {
            glDeleteProgram(externalProgram)
            externalProgram = 0
        }
        if (pendingSource != null || (externalEnabled && externalProgram == 0)) prepareExternal()
        if (grayscale && grayscaleProgram == 0) prepareGrayscale()
        if (frame.sharedToken != 0L) {
            val drawn = NativeBridge.nativeDrawPresentation(presentation,this)
            if (!drawn) uploaded?.let { renderFrame(it) }
        } else renderFrame(frame)
    }
    /** Called synchronously within SharedFrame.with_texture; never retain its GL name. */
    @androidx.annotation.Keep
    fun drawSharedTexture(source: Int, w: Int, h: Int, tw: Int, th: Int, backlight: Int, token: Long, rgb565: Boolean) {
        var frame = sharedFrame
        if (frame == null || frame.sharedToken != token) {
            frame = GameActivity.FrameSnapshot(w,h,ByteArray(0),0,tw,th,token)
            sharedFrame = frame
        }
        renderFrame(frame,source,backlight,rgb565)
    }
    private fun renderFrame(frame: GameActivity.FrameSnapshot, sharedTexture: Int = 0, backlight: Int = 11, sharedRgb565: Boolean = false) {
        glBindFramebuffer(GL_FRAMEBUFFER,0);glViewport(0,0,viewW,viewH)
        glDisable(GL_SCISSOR_TEST);glDisable(GL_BLEND);glDisable(GL_DEPTH_TEST)
        glClearColor(0f,0f,0f,1f);glClear(GL_COLOR_BUFFER_BIT)
        try {
            if ((filter=="smaa" || filter=="smaa_soft") && smaa==null) smaa=Smaa()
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
                    NativeBridge.nativeReleasePresentationFrame(presentation)
                }
                filtered = if(filter=="smaa" || filter=="smaa_soft") smaa!!.process(texture,textureW,textureH,filter == "smaa_soft") else texture
                uploaded=frame
            }
            glBindFramebuffer(GL_FRAMEBUFFER,0)
            val rect = renderedDisplayRect(viewW,viewH,frame.width,frame.height,
                frame.presentationWidth,frame.presentationHeight,turn,pocketPc,controllerFullscreen)
            val drawnW=rect.width;val drawnH=rect.height
            val x=rect.left;val y=viewH-rect.top-drawnH
            val display = when {
                externalEnabled && externalProgram != 0 -> externalProgram
                grayscale -> grayscaleProgram
                else -> program
            }
            glViewport(x,y,drawnW,drawnH);glUseProgram(display)
            glActiveTexture(GL_TEXTURE0);glBindTexture(GL_TEXTURE_2D,filtered)
            glUniform1i(glGetUniformLocation(display,"u_frame"),0)
            glUniform2f(glGetUniformLocation(display,"u_size"),textureW.toFloat(),textureH.toFloat())
            val mode = when(filter) { "none","nearest" -> 0; "bilinear","xbrz","smaa_soft" -> 1; "bicubic" -> 2; "lanczos" -> 4; else -> 3 }
            glUniform1i(glGetUniformLocation(display,"u_filter"),mode)
            val uv = when(turn) { 90 -> floatArrayOf(0f,1f,0f,-1f,1f,0f);180 -> floatArrayOf(1f,1f,-1f,0f,0f,-1f);270 -> floatArrayOf(1f,0f,0f,1f,-1f,0f);else -> floatArrayOf(0f,0f,1f,0f,0f,1f) }
            listOf("u_origin","u_dx","u_dy").forEachIndexed { i,name -> glUniform2f(glGetUniformLocation(display,name),uv[i*2],uv[i*2+1]) }
            glDrawArrays(GL_TRIANGLES,0,3)
            if (countFps) frameCounter.presented(frame)
            if (!drewFirstFrame) {
                drewFirstFrame = true
                firstFrameDrawn()
            }
        } catch (e: Exception) {
            if (sharedTexture != 0) { uploaded=null; throw e }
            fail(e)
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
        if(program!=0) glDeleteProgram(program)
        if (externalProgram != 0) glDeleteProgram(externalProgram)
        externalProgram = 0
        if (grayscaleProgram != 0) glDeleteProgram(grayscaleProgram)
        grayscaleProgram = 0
        if(sharedProgram!=0) glDeleteProgram(sharedProgram)
        if(packedProgram!=0) glDeleteProgram(packedProgram)
        if(packedTexture!=0) glDeleteTextures(1,intArrayOf(packedTexture),0)
        uploadBuffer.release()
        smaa?.releaseSharedObjects()
        texture=0;program=0;sharedProgram=0;packedProgram=0;packedTexture=0;smaa=null;uploaded=null
    }
    private fun fail(e: Exception) {
        failed=true;Log.e("PocketHLE","Android presentation failed ($filter)",e)
        Handler(Looper.getMainLooper()).post { Toast.makeText(app,"Rendering failed ($filter): ${e.message}",Toast.LENGTH_LONG).show() }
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
    private inner class Smaa {
        private val programs = listOf("edges.frag","weights.frag","blend.frag").map {
            val header="uniform vec4 u_metrics;\nuniform float u_threshold;\n#define SMAA_RT_METRICS u_metrics\n#define SMAA_GLSL_3 1\n#define SMAA_MAX_SEARCH_STEPS 16\n#define SMAA_MAX_SEARCH_STEPS_DIAG 8\n#define SMAA_CORNER_ROUNDING 25\n#define SMAA_THRESHOLD u_threshold\n"
            compileProgram(asset("reconstruction.vert"),header+asset("smaa/SMAA.glsl")+"\n"+asset("smaa/$it"))
        }
        private val area=createTexture(160,560,GL_RG8,GL_RG,app.assets.open("shaders/smaa/AreaTex.bin").use { it.readBytes() })
        private val search=createTexture(64,16,GL_R8,GL_RED,app.assets.open("shaders/smaa/SearchTex.bin").use { it.readBytes() })
        private val targets=IntArray(3)
        private val fbos=IntArray(3)
        private var width=0
        private var height=0
        fun releaseSharedObjects() {
            programs.forEach { glDeleteProgram(it) }
            glDeleteTextures(2,intArrayOf(area,search),0)
            glDeleteTextures(targets.size,targets,0)
        }
        fun process(input: Int,w: Int,h: Int,soft: Boolean): Int {
            if(width != w || height != h) {
                if(width != 0) { glDeleteTextures(3,targets,0);glDeleteFramebuffers(3,fbos,0) }
                glGenFramebuffers(3,fbos,0)
                for(i in 0..2) {
                    targets[i]=createTexture(w,h,GL_RGBA8,GL_RGBA,null)
                    glBindFramebuffer(GL_FRAMEBUFFER,fbos[i]);glFramebufferTexture2D(GL_FRAMEBUFFER,GL_COLOR_ATTACHMENT0,GL_TEXTURE_2D,targets[i],0)
                    check(glCheckFramebufferStatus(GL_FRAMEBUFFER)==GL_FRAMEBUFFER_COMPLETE) { "SMAA framebuffer incomplete" }
                }
                width=w;height=h
            }
            for(i in 0..2) {
                glBindFramebuffer(GL_FRAMEBUFFER,fbos[i]);glViewport(0,0,w,h);glClearColor(0f,0f,0f,0f);glClear(GL_COLOR_BUFFER_BIT)
                val p=programs[i];glUseProgram(p)
                glUniform4f(glGetUniformLocation(p,"u_metrics"),1f/w,1f/h,w.toFloat(),h.toFloat())
                glUniform1f(glGetUniformLocation(p,"u_threshold"),if(soft) .05f else .1f)
                val textures=when(i) { 0 -> listOf("u_color" to input);1 -> listOf("u_edges" to targets[0],"u_area" to area,"u_search" to search);else -> listOf("u_color" to input,"u_blend" to targets[1]) }
                textures.forEachIndexed { unit,(name,t) -> glActiveTexture(GL_TEXTURE0+unit);glBindTexture(GL_TEXTURE_2D,t);glUniform1i(glGetUniformLocation(p,name),unit) }
                glDrawArrays(GL_TRIANGLES,0,3)
            }
            return targets[2]
        }
    }
}
