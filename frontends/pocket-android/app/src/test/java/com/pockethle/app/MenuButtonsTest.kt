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

    @Test fun gridStopsAtEdgesAndHandlesPartialRows() {
        assertNull(gridStep(3, 10, 4, KeyEvent.KEYCODE_DPAD_RIGHT))
        assertNull(gridStep(4, 10, 4, KeyEvent.KEYCODE_DPAD_LEFT))
        assertNull(gridStep(1, 10, 4, KeyEvent.KEYCODE_DPAD_UP))
        assertEquals(9, gridStep(7, 10, 4, KeyEvent.KEYCODE_DPAD_DOWN))
        assertEquals(5, gridStep(9, 10, 4, KeyEvent.KEYCODE_DPAD_UP))
        assertNull(gridStep(7, 10, 4, KeyEvent.KEYCODE_DPAD_RIGHT))
        assertNull(gridStep(8, 10, 4, KeyEvent.KEYCODE_DPAD_LEFT))
        assertNull(gridStep(8, 10, 4, KeyEvent.KEYCODE_DPAD_DOWN))
        assertNull(gridStep(9, 10, 4, KeyEvent.KEYCODE_DPAD_DOWN))
        assertNull(gridStep(-1, 0, 4, KeyEvent.KEYCODE_DPAD_DOWN))
    }

    @Test fun decisionStartsSafelyAndOnlyMovesVertically() {
        for (size in 2..3) {
            val cursor = DecisionCursor(size)
            assertEquals(0, cursor.index)
            assertFalse(cursor.move(KeyEvent.KEYCODE_DPAD_RIGHT))
            assertTrue(cursor.move(KeyEvent.KEYCODE_DPAD_UP))
            assertEquals(0, cursor.index)
            assertTrue(cursor.move(KeyEvent.KEYCODE_DPAD_DOWN))
            assertEquals(1, cursor.index)
            assertTrue(cursor.move(KeyEvent.KEYCODE_DPAD_DOWN))
            assertEquals(size - 1, cursor.index)
        }
    }

    @Test fun leavingToolbarPreservesTheCurrentSearch() {
        assertEquals(LibraryBack.CONTENT, libraryBack(toolbar = true, searching = true))
        assertEquals(LibraryBack.CONTENT, libraryBack(toolbar = true, searching = false))
        assertEquals(LibraryBack.CLOSE_SEARCH, libraryBack(toolbar = false, searching = true))
        assertEquals(LibraryBack.SYSTEM, libraryBack(toolbar = false, searching = false))
    }
}
