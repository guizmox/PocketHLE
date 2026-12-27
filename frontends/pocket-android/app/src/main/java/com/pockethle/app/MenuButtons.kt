package com.pockethle.app

import android.app.Dialog
import android.content.DialogInterface
import android.view.KeyEvent
import android.view.View
import android.view.InputDevice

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

internal fun KeyEvent.fromController(): Boolean =
    isFromSource(InputDevice.SOURCE_GAMEPAD) || isFromSource(InputDevice.SOURCE_JOYSTICK) ||
        device?.supportsSource(InputDevice.SOURCE_GAMEPAD) == true ||
        device?.supportsSource(InputDevice.SOURCE_JOYSTICK) == true

/** Explicit decisions use their real negative action, including import cleanup.
 * Busy windows without a decision retain the platform cancellation policy. */
internal class DialogMenuKeys(
    private val negative: View? = null,
    private val choices: List<View> = emptyList(),
) : DialogInterface.OnKeyListener {
    private val buttons = MenuButtons()
    private val cursor = DecisionCursor(choices.size)

    init {
        // The window can assign native focus after the first pad event.
        // Restore the latest selection once, when the buttons have a layout.
        if (choices.isNotEmpty()) {
            val first = choices.first()
            if (first.isLaidOut) first.requestFocusFromTouch()
            else first.addOnLayoutChangeListener(object : View.OnLayoutChangeListener {
                override fun onLayoutChange(view: View, l: Int, t: Int, r: Int, b: Int,
                                            oldL: Int, oldT: Int, oldR: Int, oldB: Int) {
                    view.removeOnLayoutChangeListener(this)
                    choices[cursor.index].requestFocusFromTouch()
                }
            })
        }
    }

    override fun onKey(dialog: DialogInterface, keyCode: Int, event: KeyEvent): Boolean {
        if (dialog !is Dialog) return false
        if (negative == null) return buttons.dispatch(event, dialog::dispatchKeyEvent)
        if (choices.isNotEmpty() && keyCode in KeyEvent.KEYCODE_DPAD_UP..KeyEvent.KEYCODE_DPAD_RIGHT &&
            event.fromController()) {
            if (event.action == KeyEvent.ACTION_DOWN) move(keyCode)
            return true
        }
        return buttons.handle(event) { code ->
            when (code) {
                KeyEvent.KEYCODE_BUTTON_Y -> if (negative.isEnabled) negative.performClick()
                KeyEvent.KEYCODE_BUTTON_A -> if (choices.isEmpty()) {
                    sendKey(KeyEvent.KEYCODE_DPAD_CENTER, dialog::dispatchKeyEvent)
                } else {
                    val choice = choices[cursor.index].takeIf { it.hasFocus() } ?: negative
                    if (choice.isEnabled) choice.performClick()
                }
            }
        }
    }

    fun move(key: Int) {
        if (cursor.move(key)) choices[cursor.index].requestFocusFromTouch()
    }
}

internal class DecisionCursor(private val count: Int) {
    var index = 0
        private set

    fun move(key: Int): Boolean {
        if (count == 0) return false
        index = when (key) {
            KeyEvent.KEYCODE_DPAD_UP -> (index - 1).coerceAtLeast(0)
            KeyEvent.KEYCODE_DPAD_DOWN -> (index + 1).coerceAtMost(count - 1)
            else -> return false
        }
        return true
    }
}

internal enum class LibraryBack { CONTENT, CLOSE_SEARCH, SYSTEM }

internal fun libraryBack(toolbar: Boolean, searching: Boolean): LibraryBack = when {
    toolbar -> LibraryBack.CONTENT
    searching -> LibraryBack.CLOSE_SEARCH
    else -> LibraryBack.SYSTEM
}
