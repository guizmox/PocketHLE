package com.pockethle.app

import android.content.Context
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.appcompat.app.AlertDialog

/** Native focus navigation with controller buttons/sticks, independent of guest bindings. */
internal open class ControllerDialog(context: Context, private val hostKey: (KeyEvent) -> Boolean) : AlertDialog(context) {
    var controllerCancel = true
    private val directions = ControllerDirections()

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

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        directions.dispatch(event) { direction ->
            super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, direction))
            super.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, direction))
        } || super.dispatchGenericMotionEvent(event)
}
