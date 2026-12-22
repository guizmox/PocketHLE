package com.pockethle.app

import android.app.Dialog
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.opengl.GLSurfaceView
import android.os.Bundle
import android.widget.CheckBox
import android.widget.LinearLayout
import androidx.appcompat.app.AlertDialog
import androidx.fragment.app.DialogFragment
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.nio.ByteBuffer

/** An independent EGL context, never attached to a running game's presentation. */
class ShaderPreviewDialog : DialogFragment() {
    private var original = false
    private var surface: GLSurfaceView? = null

    override fun onCreateDialog(savedInstanceState: Bundle?): Dialog {
        val context = requireContext()
        val args = requireArguments()
        val name = requireNotNull(args.getString("name"))
        val filter = requireNotNull(args.getString("filter"))
        val params = requireNotNull(args.getBundle("parameters"))
        val values = params.keySet().associateWith { params.getFloat(it) }
        val renderer = AndroidFrameRenderer(context, filter)
        val view = GLSurfaceView(context)
        surface = view
        original = savedInstanceState?.getBoolean("original") == true
        val compare = CheckBox(context).apply {
            text = "Show without shader"
            isEnabled = false
            isChecked = original
            setOnCheckedChangeListener { _, checked ->
                original = checked
                view.queueEvent { renderer.bypassShader = checked }
                view.requestRender()
            }
        }
        var failed = false
        renderer.previewFailure = { message ->
            if (surface === view) {
                failed = true
                compare.isEnabled = false
                compare.text = message
            }
        }
        view.setEGLContextClientVersion(3)
        view.setRenderer(renderer)
        view.renderMode = GLSurfaceView.RENDERMODE_WHEN_DIRTY
        val layout = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            val metrics = resources.displayMetrics
            addView(view, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                minOf(metrics.widthPixels * 3 / 5, metrics.heightPixels * 2 / 5)
            ))
            addView(compare)
        }
        val dialog = AlertDialog.Builder(context)
            .setTitle(name)
            .setView(layout)
            .setPositiveButton("Close", null)
            .create()
        val app = context.applicationContext
        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val file = ExternalShader.files(LibraryPaths.root(app)).first { it.name == name }
                    val effect = ExternalShader.load(file, values)
                    val bitmap = app.assets.open("shaders/preview.png").use {
                        checkNotNull(BitmapFactory.decodeStream(it))
                    }
                    val frame = try {
                        check(bitmap.config == Bitmap.Config.ARGB_8888 && bitmap.rowBytes == bitmap.width * 4)
                        val pixels = ByteBuffer.allocate(bitmap.byteCount)
                        bitmap.copyPixelsToBuffer(pixels)
                        GameActivity.FrameSnapshot(bitmap.width, bitmap.height, pixels.array(), 0)
                    } finally {
                        bitmap.recycle()
                    }
                    frame to effect
                }
            }
            if (surface !== view) return@launch
            val (frame, effect) = result.getOrElse {
                compare.text = "Preview unavailable"
                return@launch
            }
            val bypass = compare.isChecked
            view.queueEvent {
                renderer.bypassShader = bypass
                renderer.selectShader(effect)
                renderer.submit(frame)
            }
            view.requestRender()
            compare.isEnabled = !failed
        }
        return dialog
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putBoolean("original", original)
    }

    override fun onResume() {
        super.onResume()
        surface?.onResume()
    }

    override fun onPause() {
        surface?.onPause()
        super.onPause()
    }

    override fun onDestroyView() {
        surface = null
        super.onDestroyView()
    }

    companion object {
        fun create(settings: GameSettings) = ShaderPreviewDialog().apply {
            arguments = Bundle().apply {
                putString("name", settings.displayShader)
                putString("filter", settings.upscaleFilter)
                putBundle("parameters", Bundle().apply {
                    settings.shaderParameters.forEach { (key, value) -> putFloat(key, value) }
                })
            }
        }
    }
}
