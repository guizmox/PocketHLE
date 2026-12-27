package com.pockethle.app

import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent

/** Translate the hat or left stick into the same steps as the D-pad. */
internal class ControllerDirections {
    private var lastDirection = 0
    private var nextMove = 0L

    fun dispatch(event: MotionEvent, move: (Int) -> Unit): Boolean {
        if (!event.isFromSource(InputDevice.SOURCE_JOYSTICK) && !event.isFromSource(InputDevice.SOURCE_GAMEPAD)) return false
        if (event.actionMasked != MotionEvent.ACTION_MOVE) {
            lastDirection = 0
            return true
        }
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
            move(direction)
            nextMove = event.eventTime + 180
        }
        lastDirection = direction
        return true
    }
}

/** A pad can report one squeeze through both a button and an axis. */
internal class ToolbarTriggers {
    private val keys = mutableSetOf<Pair<Int, Boolean>>()
    private val axes = mutableSetOf<Pair<Int, Boolean>>()

    private fun update(source: MutableSet<Pair<Int, Boolean>>, device: Int, right: Boolean,
                       pressed: Boolean, step: (Boolean) -> Unit) {
        val key = device to right
        val wasDown = key in keys || key in axes
        if (!pressed) source.remove(key)
        else if (source.add(key) && !wasDown) step(right)
    }

    fun key(event: KeyEvent, step: (Boolean) -> Unit) {
        if (event.repeatCount != 0) return
        update(keys, event.deviceId, event.keyCode == KeyEvent.KEYCODE_BUTTON_R2,
            event.action == KeyEvent.ACTION_DOWN, step)
    }

    fun motion(event: MotionEvent, step: (Boolean) -> Unit) {
        if (!event.isFromSource(InputDevice.SOURCE_JOYSTICK) || event.actionMasked != MotionEvent.ACTION_MOVE) return
        fun axis(id: Int, fallback: Int, right: Boolean) {
            val value = maxOf(event.getAxisValue(id), event.getAxisValue(fallback))
            if (value >= 0.6f || value <= 0.3f) update(axes, event.deviceId, right, value >= 0.6f, step)
        }
        axis(MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_BRAKE, false)
        axis(MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_GAS, true)
    }

    fun clear() {
        keys.clear()
        axes.clear()
    }
}

/** Spatial movement never wraps horizontally or leaves the grid implicitly. */
internal fun gridStep(index: Int, count: Int, columns: Int, key: Int): Int? {
    if (index !in 0 until count || columns <= 0) return null
    return when (key) {
        KeyEvent.KEYCODE_DPAD_LEFT -> if (index % columns > 0) index - 1 else null
        KeyEvent.KEYCODE_DPAD_RIGHT -> if (index % columns < columns - 1 && index + 1 < count) index + 1 else null
        KeyEvent.KEYCODE_DPAD_UP -> if (index >= columns) index - columns else null
        KeyEvent.KEYCODE_DPAD_DOWN -> if (index / columns < (count - 1) / columns)
            (index + columns).coerceAtMost(count - 1) else null
        else -> null
    }
}
