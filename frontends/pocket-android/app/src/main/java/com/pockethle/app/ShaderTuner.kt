package com.pockethle.app

import android.content.Context
import android.view.Gravity
import android.widget.Button
import android.widget.CheckBox
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.SeekBar
import android.widget.TextView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import kotlin.math.roundToInt

// All dimensions are local to the usable area, below the toolbar.
internal fun tuningViewport(w: Int, h: Int, density: Float): ControlRect {
    if (w < 560 * density || w < h) return ControlRect(0, 0, w, (h + 1) / 2)
    val side = minOf(w / 4, (260 * density).roundToInt())
    return ControlRect(side, 0, w - 2 * side, h)
}

/** A transparent centre leaves the existing surface and its pointer input in place. */
internal class ShaderTuner(
    context: Context,
    private val saved: ExternalShader.Effect,
    private val applyEffect: (ExternalShader.Effect, Boolean) -> Unit,
    private val finish: (ExternalShader.Effect, Boolean) -> Unit,
) : FrameLayout(context) {
    private var draft = saved
    private val original = CheckBox(context).apply { text = "Original" }
    private val bar = HorizontalScrollView(context)
    private val left = ScrollView(context)
    private val right = ScrollView(context)

    init {
        // The game host is always dark, including when Android uses a light theme.
        val colors = context.obtainStyledAttributes(intArrayOf(android.R.attr.colorBackground))
        val background = colors.getColor(0, 0xff080d15.toInt())
        colors.recycle()
        for (panel in listOf(bar, left, right)) panel.setBackgroundColor(background)
        bar.isFillViewport = true
        val buttons = LinearLayout(context).apply { gravity = Gravity.CENTER }
        fun button(label: String, action: () -> Unit) {
            buttons.addView(Button(context).apply {
                text = label
                isAllCaps = false
                setOnClickListener { action() }
            })
        }
        button("Save") { finish(draft, true) }
        button("Defaults") {
            draft = saved.copy(values = emptyMap())
            populate()
            if (original.isChecked) original.isChecked = false else applyEffect(draft, false)
        }
        original.setOnCheckedChangeListener { _, checked -> applyEffect(draft, checked) }
        buttons.addView(original)
        button("Cancel") { cancel() }
        bar.addView(buttons)
        addView(bar)
        addView(left)
        addView(right)
        populate()
    }

    fun cancel() = finish(saved, false)

    private fun populate() {
        val params = requireNotNull(saved.preset).parameters
        val split = (params.size + 1) / 2
        val numbers = java.text.DecimalFormat("0.######")
        fun column(scroll: ScrollView, items: List<LibretroPreset.Parameter>) {
            scroll.removeAllViews()
            val list = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
            scroll.addView(list)
            for (p in items) {
                val label = TextView(context).apply { gravity = Gravity.CENTER }
                fun update(value: Float) {
                    label.text = p.label + "  " + if (p.step < 0.000001f) value.toString() else numbers.format(value)
                }
                list.addView(label)
                val value = p.value(draft.values)
                update(value)
                list.addView(SeekBar(context).apply {
                    contentDescription = p.label
                    minimumHeight = dp(44)
                    max = ((p.max - p.min) / p.step).roundToInt()
                    progress = ((value - p.min) / p.step).roundToInt()
                    setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                        override fun onProgressChanged(bar: SeekBar, index: Int, fromUser: Boolean) {
                            if (!fromUser) return
                            val next = (p.min + index * p.step).coerceIn(p.min, p.max)
                            update(next)
                            draft = draft.copy(values = draft.values + (p.id to next))
                            applyEffect(draft, original.isChecked)
                        }
                        override fun onStartTrackingTouch(bar: SeekBar) {}
                        override fun onStopTrackingTouch(bar: SeekBar) {}
                    })
                })
            }
        }
        column(left, params.take(split))
        column(right, params.drop(split))
    }

    private fun dp(value: Int) = (value * resources.displayMetrics.density).roundToInt()

    fun arrange(width: Int, height: Int, game: LayoutParams) {
        val safe = ViewCompat.getRootWindowInsets(this)?.getInsets(WindowInsetsCompat.Type.displayCutout())
            ?: androidx.core.graphics.Insets.NONE
        val w = (width - safe.left - safe.right).coerceAtLeast(1)
        val top = safe.top + dp(52)
        val h = (height - safe.bottom - top).coerceAtLeast(1)
        val screen = tuningViewport(w, h, resources.displayMetrics.density)
        val side = if (screen.x == 0) w / 2 else screen.x
        val offset = if (screen.x == 0) screen.h else 0
        game.setMargins(safe.left + screen.x, top, safe.right + screen.x, safe.bottom + h - screen.h)
        fun place(view: android.view.View, x: Int, y: Int, width: Int, height: Int) {
            val p = view.layoutParams as LayoutParams
            p.gravity = Gravity.TOP or Gravity.LEFT
            p.leftMargin = x
            p.topMargin = y
            p.width = width
            p.height = height
        }
        place(bar, safe.left, safe.top, w, dp(52))
        place(left, safe.left, top + offset, side, h - offset)
        place(right, safe.left + w - side, top + offset, side, h - offset)
    }
}
