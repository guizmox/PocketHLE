package com.pockethle.app

import android.app.Dialog
import android.content.DialogInterface
import android.view.KeyEvent

/** Only complete presses owned by this menu can activate or dismiss it. */
internal class MenuButtons {
    private var held: Pair<Int, Int>? = null

    fun handle(event: KeyEvent, action: (Int) -> Unit): Boolean =
        handle(event.deviceId, event.keyCode, event.action, event.repeatCount, event.isCanceled, action)

    fun handle(device: Int, code: Int, phase: Int, repeat: Int, cancelled: Boolean, action: (Int) -> Unit): Boolean {
        if (code != KeyEvent.KEYCODE_BUTTON_A && code != KeyEvent.KEYCODE_BUTTON_Y &&
            code != KeyEvent.KEYCODE_BUTTON_B && code != KeyEvent.KEYCODE_BUTTON_X) return false
        val key = device to code
        when (phase) {
            KeyEvent.ACTION_DOWN -> if (repeat == 0) held = key
            KeyEvent.ACTION_UP -> if (held == key) {
                held = null
                if (!cancelled) action(code)
            }
        }
        return true
    }

    fun clear() { held = null }

    fun dispatch(event: KeyEvent, send: (KeyEvent) -> Boolean) = handle(event) { code ->
        when (code) {
            KeyEvent.KEYCODE_BUTTON_A -> sendKey(KeyEvent.KEYCODE_DPAD_CENTER, send)
            KeyEvent.KEYCODE_BUTTON_Y -> sendKey(KeyEvent.KEYCODE_BACK, send)
        }
    }
}

internal fun sendKey(code: Int, send: (KeyEvent) -> Boolean) {
    send(KeyEvent(KeyEvent.ACTION_DOWN, code))
    send(KeyEvent(KeyEvent.ACTION_UP, code))
}

/** Dispatch through the dialog so Android retains its normal cancellation policy. */
internal class DialogMenuKeys : DialogInterface.OnKeyListener {
    private val buttons = MenuButtons()
    override fun onKey(dialog: DialogInterface, keyCode: Int, event: KeyEvent): Boolean =
        dialog is Dialog && buttons.dispatch(event, dialog::dispatchKeyEvent)
}
