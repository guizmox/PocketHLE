package com.pockethle.app

import android.content.Intent
import android.os.Bundle
import android.view.MotionEvent
import android.widget.LinearLayout
import android.widget.TextView
import android.view.KeyEvent
import android.view.View
import android.view.Window
import android.view.WindowManager
import androidx.appcompat.app.AppCompatActivity

/** Reserved physical host keys are handled before launcher widgets or capture dialogs. */
abstract class HostKeyActivity : AppCompatActivity() {
    private val hostController = DeckHostTracker()
    private val menuDirections = ControllerDirections()
    private var footer: TextView? = null

    protected fun setMenuContent(layout: Int) = setMenuContent(layoutInflater.inflate(layout, null))

    protected fun setMenuContent(content: View) {
        val visible = footer?.isShown == true
        val root = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        root.addView(content, LinearLayout.LayoutParams(-1, 0, 1f))
        footer = TextView(this).apply {
            visibility = View.GONE
            gravity = android.view.Gravity.CENTER
            textSize = 12f
            val pad = (4 * resources.displayMetrics.density).toInt()
            setPadding(pad, pad, pad, pad)
            root.addView(this, LinearLayout.LayoutParams(-1, -2))
        }
        setContentView(root)
        if (visible) showMenuHint()
    }

    protected open fun menuHint() = "↑↓ Navigate   ←→ Adjust   {South} Select   {North} Back"

    protected fun refreshMenuHint() {
        if (footer?.isShown == true) showMenuHint()
    }

    protected fun showMenuHint() {
        val hint = footer ?: return
        val label = ControllerLabels.text(menuHint())
        if (hint.text != label) hint.text = label
        hint.visibility = View.VISIBLE
    }

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        val handled = super.dispatchTouchEvent(event)
        if (event.actionMasked == MotionEvent.ACTION_UP) footer?.visibility = View.GONE
        return handled
    }

    protected open fun moveMenu(direction: Int) {
        // Let AndroidX dispatch horizontal keys to the focused preference row
        // without letting focus escape to a neighbouring widget at either limit.
        if (direction == KeyEvent.KEYCODE_DPAD_LEFT || direction == KeyEvent.KEYCODE_DPAD_RIGHT) {
            val current = currentFocus ?: return
            sendKey(direction, current::dispatchKeyEvent)
        } else {
            sendKey(direction) { super.dispatchKeyEvent(it) }
        }
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean =
        menuDirections.dispatch(event) {
            moveMenu(it)
            showMenuHint()
        } || super.dispatchGenericMotionEvent(event)

    protected open fun hostGizmondo() = false
    protected open fun reservedInputAttempt() {}

    private var hostFullscreen = false
    private val normalWindows = java.util.WeakHashMap<Window, Pair<Int, Int>>()
    private var barWasShowing = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        hostFullscreen = savedInstanceState?.getBoolean("host_fullscreen") ?: false
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putBoolean("host_fullscreen", hostFullscreen)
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
        if (event.fromController()) {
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
            DeckInputPolicy.Action.SESSION_MENU, DeckInputPolicy.Action.TOGGLE_SHADER, DeckInputPolicy.Action.NEXT_FILTER -> {} // Requires an active game image.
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

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val pad = event.fromController()
        if (pad && event.keyCode in KeyEvent.KEYCODE_DPAD_UP..KeyEvent.KEYCODE_DPAD_RIGHT) {
            ControllerLabels.observe(event)
            if (event.action == KeyEvent.ACTION_DOWN) moveMenu(event.keyCode)
            showMenuHint()
            return true
        }
        val handled = handleHostKeyEvent(event) ||
            menuButtons.handle(event, ::menuAction) ||
            super.dispatchKeyEvent(event)
        if (pad) showMenuHint()
        return handled
    }
}
