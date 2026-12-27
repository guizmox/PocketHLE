package com.pockethle.app

import android.content.Context
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.appcompat.app.AlertDialog

/** Native focus navigation with controller buttons/sticks, independent of guest bindings. */
internal open class ControllerDialog(context: Context, private val hostKey: (KeyEvent) -> Boolean) : AlertDialog(context) {
    var controllerCancel = true
    var decision: DialogMenuKeys? = null
    private val buttons = MenuButtons()
    private val directions = ControllerDirections()

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (hostKey(event)) return true
        if (event.keyCode == KeyEvent.KEYCODE_ESCAPE) {
            if (event.action == KeyEvent.ACTION_UP && controllerCancel) cancel()
            return true
        }
        if (decision?.onKey(this, event.keyCode, event) == true) return true
        if (buttons.handle(event) { code ->
                when (code) {
                    KeyEvent.KEYCODE_BUTTON_A -> sendKey(KeyEvent.KEYCODE_DPAD_CENTER) { super.dispatchKeyEvent(it) }
                    KeyEvent.KEYCODE_BUTTON_Y -> if (controllerCancel) cancel()
                }
            }) return true
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        directions.dispatch(event) { direction ->
            decision?.move(direction) ?: sendKey(direction) { super.dispatchKeyEvent(it) }
        } || super.dispatchGenericMotionEvent(event)
}

/** The negative button is always first. A list retains its own cursor. */
internal fun AlertDialog.configureDecision(vararg actions: Int) {
    val cancel = requireNotNull(getButton(AlertDialog.BUTTON_NEGATIVE))
    val choices = if (actions.isEmpty()) emptyList() else listOf(cancel) +
        actions.asIterable().mapNotNull { getButton(it)?.takeIf { button -> button.visibility == android.view.View.VISIBLE && button.isEnabled } }
    val keys = DialogMenuKeys(cancel, choices)
    if (this is ControllerDialog) decision = keys else setOnKeyListener(keys)
}

internal fun AlertDialog.Builder.showDecision(vararg actions: Int) {
    show().configureDecision(*actions)
}
