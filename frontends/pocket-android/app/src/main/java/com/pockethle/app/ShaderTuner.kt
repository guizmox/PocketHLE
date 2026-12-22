package com.pockethle.app

import android.view.View
import android.view.Gravity
import android.widget.Button
import android.widget.CheckBox
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.SeekBar
import android.widget.TextView
import kotlin.math.roundToInt

internal data class TuningSlots(val bar: ControlRect, val left: ControlRect, val right: ControlRect)

// Consume only the banks and toolbar outside the existing control layout's screen.
internal fun tuningSlots(w: Int, h: Int, screen: ControlRect): TuningSlots {
    if (screen.x == 0) {
        val remaining = (h - screen.h).coerceAtLeast(0)
        val barHeight = minOf(remaining, h / 12)
        val columnHeight = remaining - barHeight
        return TuningSlots(
            ControlRect(0, h - barHeight, w, barHeight),
            ControlRect(0, screen.h, w / 2, columnHeight),
            ControlRect(w / 2, screen.h, w - w / 2, columnHeight),
        )
    }
    val right = screen.x + screen.w
    return TuningSlots(
        ControlRect(0, 0, w, screen.y),
        ControlRect(0, screen.y, screen.x, h - screen.y),
        ControlRect(right, screen.y, (w - right).coerceAtLeast(0), h - screen.y),
    )
}

/** A transparent centre leaves the existing surface and its pointer input in place. */
internal class ShaderTuner(
    private val controls: View,
    private val saved: ExternalShader.Effect,
    private val applyEffect: (ExternalShader.Effect, Boolean) -> Unit,
    private val finish: (ExternalShader.Effect, Boolean) -> Unit,
) : FrameLayout(controls.context) {
    private var draft = saved
    private val original = CheckBox(context).apply { text = "Original" }
    fun toggleOriginal() = original.toggle()
    private val bar = HorizontalScrollView(context)
    private val inline = (controls as? PocketPcControls)?.hostActionsOnly == true
    private val buttons = LinearLayout(context).apply { gravity = Gravity.CENTER }
    private val left = ScrollView(context)
    private val right = ScrollView(context)

    init {
        // The game host is always dark, including when Android uses a light theme.
        val colors = context.obtainStyledAttributes(intArrayOf(android.R.attr.colorBackground))
        val background = colors.getColor(0, 0xff080d15.toInt())
        colors.recycle()
        for (panel in listOf(bar, left, right)) panel.setBackgroundColor(background)
        bar.isFillViewport = true
        fun button(label: String, action: () -> Unit) {
            buttons.addView(Button(context).apply {
                text = label
                isAllCaps = false
                setPadding(dp(10), 0, dp(10), 0)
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
        if (inline) buttons.addView(left) else {
            addView(left)
            addView(right)
        }
        populate()
    }

    fun cancel() = finish(saved, false)

    private fun populate() {
        val params = requireNotNull(saved.preset).parameters
        val split = (params.size + 1) / 2
        val numbers = java.text.DecimalFormat("0.######")
        fun column(scroll: ScrollView, items: List<LibretroPreset.Parameter>) {
            scroll.removeAllViews()
            val list = LinearLayout(context).apply {
                orientation = if (inline) LinearLayout.HORIZONTAL else LinearLayout.VERTICAL
                gravity = Gravity.CENTER_VERTICAL
            }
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
                    if (inline) minimumWidth = dp(160) else minimumHeight = dp(44)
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
        if (inline) column(left, params) else {
            column(left, params.take(split))
            column(right, params.drop(split))
        }
    }

    private fun dp(value: Int) = (value * resources.displayMetrics.density).roundToInt()

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        // The game root is measured first, with its normal controls invisible but present.
        val root = controls.parent as View
        val w = controls.measuredWidth
        val h = controls.measuredHeight
        val screen = when (controls) {
            is PocketPcControls -> controls.geometry.screen
            is GizmondoControls -> controls.geometry.screen
            else -> error("Unknown game controls")
        }
        val slots = tuningSlots(w, h, screen)
        fun place(view: View, rect: ControlRect) {
            val p = view.layoutParams as LayoutParams
            p.gravity = Gravity.TOP or Gravity.LEFT
            p.leftMargin = root.paddingLeft + rect.x
            p.topMargin = root.paddingTop + rect.y
            p.width = rect.w
            p.height = rect.h
        }
        place(bar, slots.bar)
        if (!inline) {
            place(left, slots.left)
            place(right, slots.right)
        }
        super.onMeasure(widthMeasureSpec, heightMeasureSpec)
    }
}
