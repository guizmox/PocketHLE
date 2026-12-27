package com.pockethle.app

import android.view.KeyEvent
import org.junit.Assert.*
import org.junit.Test

class MenuButtonsTest {
    @Test fun onlyPairedPressFromTheSameControllerActsOnce() {
        val buttons = MenuButtons()
        val actions = mutableListOf<Int>()
        fun key(phase: Int, device: Int = 1, repeat: Int = 0, cancelled: Boolean = false) =
            buttons.handle(device, KeyEvent.KEYCODE_BUTTON_Y, phase, repeat, cancelled) { actions.add(it) }
        key(KeyEvent.ACTION_UP)
        key(KeyEvent.ACTION_DOWN)
        key(KeyEvent.ACTION_UP, device = 2)
        key(KeyEvent.ACTION_UP, cancelled = true)
        key(KeyEvent.ACTION_DOWN)
        buttons.clear()
        key(KeyEvent.ACTION_DOWN, repeat = 1)
        key(KeyEvent.ACTION_UP)
        assertTrue(actions.isEmpty())
        key(KeyEvent.ACTION_DOWN)
        key(KeyEvent.ACTION_DOWN, repeat = 1)
        key(KeyEvent.ACTION_UP)
        key(KeyEvent.ACTION_UP)
        assertEquals(listOf(KeyEvent.KEYCODE_BUTTON_Y), actions)
    }
}
