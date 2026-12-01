package com.pockethle.app

import android.content.Context
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.appcompat.app.AlertDialog

/** Native focus navigation with controller buttons/sticks, independent of guest bindings. */
class AddDataDialog(context: Context, private val hostKey: (KeyEvent) -> Boolean) : AlertDialog(context) {
    var controllerCancel = true
    private var lastDirection = 0
    private var nextMove = 0L

    fun setChoices(items: List<String>, searchable: Boolean = false, choose: (Int) -> Unit) {
        var visible = items.indices.toList()
        val adapter = android.widget.ArrayAdapter(context, android.R.layout.simple_list_item_1, items.toMutableList())
        val list = android.widget.ListView(context).apply {
            this.adapter = adapter
            setOnItemClickListener { _, _, index, _ -> visible.getOrNull(index)?.let(choose) }
        }
        val container = android.widget.LinearLayout(context).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            if (searchable) {
                addView(android.widget.EditText(context).apply {
                    hint = "Filter by executable name or folder"
                    setSingleLine(true)
                    addTextChangedListener(object : android.text.TextWatcher {
                        override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) = Unit
                        override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) {
                            val query = s.toString().replace('\\', '/').lowercase(java.util.Locale.ROOT)
                            visible = items.indices.filter { items[it].replace('\\', '/').lowercase(java.util.Locale.ROOT).contains(query) }
                            adapter.setNotifyOnChange(false)
                            adapter.clear()
                            adapter.addAll(visible.map { items[it] })
                            adapter.notifyDataSetChanged()
                            list.setSelection(0)
                        }
                        override fun afterTextChanged(s: android.text.Editable?) = Unit
                    })
                })
            }
            addView(list, android.widget.LinearLayout.LayoutParams(android.view.ViewGroup.LayoutParams.MATCH_PARENT,
                (context.resources.displayMetrics.heightPixels * 0.45f).toInt()))
        }
        setView(container)
        setOnShowListener { list.requestFocus(); list.setSelection(0) }
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (hostKey(event)) return true
        if (event.keyCode == KeyEvent.KEYCODE_ESCAPE) {
            if (event.action == KeyEvent.ACTION_UP && controllerCancel) cancel()
            return true
        }
        val source = event.device?.sources ?: event.source
        val pad = source and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD ||
            source and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK
        if (pad) {
            when (InputBindings.controllerName(event.keyCode)) {
                "South" -> return super.dispatchKeyEvent(KeyEvent(event.downTime, event.eventTime, event.action,
                    KeyEvent.KEYCODE_DPAD_CENTER, event.repeatCount))
                "East" -> {
                    if (event.action == KeyEvent.ACTION_UP && controllerCancel) cancel()
                    return true
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        if (event.source and InputDevice.SOURCE_JOYSTICK != InputDevice.SOURCE_JOYSTICK) return super.dispatchGenericMotionEvent(event)
        fun axis(hat: Int, stick: Int): Float {
            val value = event.getAxisValue(hat)
            return if (kotlin.math.abs(value) > 0.5f) value else event.getAxisValue(stick)
        }
        val x = axis(MotionEvent.AXIS_HAT_X, MotionEvent.AXIS_X)
        val y = axis(MotionEvent.AXIS_HAT_Y, MotionEvent.AXIS_Y)
        val direction = when {
            x < -0.5f -> KeyEvent.KEYCODE_DPAD_LEFT
            x > 0.5f -> KeyEvent.KEYCODE_DPAD_RIGHT
            y < -0.5f -> KeyEvent.KEYCODE_DPAD_UP
            y > 0.5f -> KeyEvent.KEYCODE_DPAD_DOWN
            else -> 0
        }
        if (direction != 0 && (direction != lastDirection || event.eventTime >= nextMove)) {
            super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, direction))
            super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, direction))
            nextMove = event.eventTime + 180
        }
        lastDirection = direction
        return true
    }
}
