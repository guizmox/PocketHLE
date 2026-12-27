package com.pockethle.app

import android.content.Intent
import android.os.Bundle
import android.view.InputDevice
import android.view.KeyEvent
import android.view.View
import android.view.Window
import android.view.WindowManager
import androidx.appcompat.app.AppCompatActivity

/** Reserved physical host keys are handled before launcher widgets or capture dialogs. */
abstract class HostKeyActivity : AppCompatActivity() {
    private val hostController = DeckHostTracker()

    protected open fun hostGizmondo() = false
    protected open fun reservedInputAttempt() {}

    private var hostFullscreen = false
    private val normalWindows = java.util.WeakHashMap<Window, Pair<Int, Int>>()
    private var barWasShowing = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        hostFullscreen = savedInstanceState?.getBoolean("host_fullscreen") ?: false
    }

    override fun onSaveInstanceState(out: Bundle) {
        super.onSaveInstanceState(out)
        out.putBoolean("host_fullscreen", hostFullscreen)
    }

    override fun onResume() {
        super.onResume()
        if (hostFullscreen && supportActionBar?.isShowing == true) {
            barWasShowing = true
            supportActionBar?.hide()
        }
        applyHostFullscreen(window)
    }

    protected fun applyHostFullscreen(target: Window) {
        if (hostFullscreen) {
            normalWindows.putIfAbsent(
                target,
                target.attributes.flags to target.decorView.systemUiVisibility,
            )
            target.addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN)
            target.decorView.systemUiVisibility =
                target.decorView.systemUiVisibility or
                    View.SYSTEM_UI_FLAG_FULLSCREEN or
                    View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
        } else
            normalWindows.remove(target)?.let { (flags, ui) ->
                target.setFlags(flags, WindowManager.LayoutParams.FLAG_FULLSCREEN)
                target.decorView.systemUiVisibility = ui
            }
    }

    protected open fun onHostFullscreenChanged() {}

    protected fun handleHostKeyEvent(event: KeyEvent): Boolean {
        ControllerLabels.observe(event)
        val source = event.device?.sources ?: event.source
        val pad =
            source and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD ||
                source and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK
        if (pad) {
            val control = InputBindings.controllerName(event.keyCode) ?: return false
            if (!DeckInputPolicy.reserved(control, hostGizmondo())) return false
            if (event.action == KeyEvent.ACTION_DOWN) {
                if(event.repeatCount==0) reservedInputAttempt()
                hostController.down(event.deviceId, control, event.eventTime, hostGizmondo())
            } else if (event.action == KeyEvent.ACTION_UP) {
                hostController.up(event.deviceId, control, event.eventTime, hostGizmondo())?.let {
                    runHostAction(it)
                }
            }
            return true
        }
        val name = InputBindings.keyName(event) ?: return false
        if (!DeckInputPolicy.reservedKey(name)) return false
        if (event.action != KeyEvent.ACTION_DOWN || event.repeatCount != 0) return true
        reservedInputAttempt()
        DeckInputPolicy.key(name)?.let { runHostAction(it) }
        return true
    }

    private fun runHostAction(action: DeckInputPolicy.Action) {
        when (action) {
            DeckInputPolicy.Action.ROTATION -> {} // Requires an active game image.
            DeckInputPolicy.Action.EXIT -> {
                startActivity(
                    Intent(this, MainActivity::class.java)
                        .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                )
                if (this !is MainActivity) finish()
            }
            DeckInputPolicy.Action.TOGGLE_SHADER, DeckInputPolicy.Action.NEXT_FILTER -> {} // Requires an active game image.
            DeckInputPolicy.Action.FULLSCREEN -> {
                if (!hostFullscreen) barWasShowing = supportActionBar?.isShowing == true
                hostFullscreen = !hostFullscreen
                if (hostFullscreen) supportActionBar?.hide()
                else if (barWasShowing) supportActionBar?.show()
                applyHostFullscreen(window)
                onHostFullscreenChanged()
            }
        }
    }

    private val menuButtons = MenuButtons()

    protected open fun menuAction(code: Int) {
        when (code) {
            KeyEvent.KEYCODE_BUTTON_A -> sendKey(KeyEvent.KEYCODE_DPAD_CENTER) { super.dispatchKeyEvent(it) }
            KeyEvent.KEYCODE_BUTTON_Y -> onBackPressedDispatcher.onBackPressed()
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus) menuButtons.clear()
    }

    override fun onPause() {
        menuButtons.clear()
        hostController.clear()
        super.onPause()
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean =
        handleHostKeyEvent(event) ||
            menuButtons.handle(event, ::menuAction) ||
            super.dispatchKeyEvent(event)
}
