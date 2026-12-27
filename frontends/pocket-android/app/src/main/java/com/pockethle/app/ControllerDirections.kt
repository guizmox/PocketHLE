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
