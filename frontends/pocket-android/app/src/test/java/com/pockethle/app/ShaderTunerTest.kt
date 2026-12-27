package com.pockethle.app

import android.view.KeyEvent
import org.junit.Assert.*
import org.junit.Test

class ShaderTunerTest {
    @Test fun verticalNavigationCrossesColumnsAndHorizontalInputKeepsFocus() {
        for (count in listOf(4 + 5, 4 + 19, 4 + 20)) {
            var index = -1
            for (expected in 0 until count) {
                index = tuningFocusIndex(KeyEvent.KEYCODE_DPAD_DOWN, index, count)
                assertEquals(expected, index)
                assertEquals(index, tuningFocusIndex(KeyEvent.KEYCODE_DPAD_LEFT, index, count))
                assertEquals(index, tuningFocusIndex(KeyEvent.KEYCODE_DPAD_RIGHT, index, count))
            }
            index = tuningFocusIndex(KeyEvent.KEYCODE_DPAD_DOWN, index, count)
            assertEquals(0, index)
            for (expected in count - 1 downTo 0) {
                index = tuningFocusIndex(KeyEvent.KEYCODE_DPAD_UP, index, count)
                assertEquals(expected, index)
            }
        }
    }

    @Test fun resumingRecognizesReloadedPresetsAndStandaloneShaders() {
        val preset = LibretroPreset(emptyList(), emptyList(), "preset")
        val active = ExternalShader.Effect(java.io.File("A.glslp"), "", preset)
        assertTrue(sameDisplayShader(active, active.copy(preset = preset.copy())))
        assertFalse(sameDisplayShader(active, active.copy(file = java.io.File("B.glslp"))))
        assertFalse(sameDisplayShader(active, active.copy(preset = preset.copy(descriptor = "changed"))))
        val single = ExternalShader.Effect(java.io.File("A.glsl"), "source")
        assertTrue(sameDisplayShader(single, single.copy()))
        assertFalse(sameDisplayShader(single, single.copy(code = "changed")))
        assertFalse(sameDisplayShader(single, null))
        assertFalse(sameDisplayShader(null, null))
    }

    @Test fun tuningOnlyUpdatesTheCurrentSelection() {
        val preset = LibretroPreset(emptyList(), emptyList(), "")
        val active = ExternalShader.Effect(java.io.File("A.glslp"), "", preset)
        val edit = active.copy(values = mapOf("GAIN" to 0.5f))
        assertTrue(sameTuningPreset(active, edit))
        assertFalse(sameTuningPreset(null, edit))
        assertFalse(sameTuningPreset(active, null))
        assertFalse(sameTuningPreset(active, edit.copy(file = java.io.File("B.glslp"))))
        // Even a reimport with the same name and text is a new selection.
        assertFalse(sameTuningPreset(active, edit.copy(preset = preset.copy())))
        assertFalse(sameTuningPreset(active.copy(preset = null), edit.copy(preset = null)))
    }

    @Test fun panelsRespectExistingScreenAndPortraitFooter() {
        for (density in listOf(1f, 2.625f, 3f)) {
            for ((w, h) in listOf(2400 to 1080, 1080 to 2019, 1281 to 720, 720 to 1281)) {
                fun check(screen: ControlRect) {
                    val slots = tuningSlots(w, h, screen)
                    for (rect in listOf(slots.left, slots.right, slots.bar)) {
                        assertTrue(rect.x >= 0 && rect.y >= 0 && rect.w > 0 && rect.h > 0)
                        assertTrue(rect.x + rect.w <= w && rect.y + rect.h <= h)
                        assertTrue(rect.x + rect.w <= screen.x || rect.x >= screen.x + screen.w ||
                            rect.y + rect.h <= screen.y || rect.y >= screen.y + screen.h)
                    }
                    if (w < h) assertEquals(screen.h, slots.left.y)
                }
                for (big in listOf(false, true)) {
                    if (w > h) check(GizmondoGeometry.calculate(w, h, density, big).screen)
                    for (controller in listOf(false, true)) {
                        check(PocketPcGeometry.calculate(w, h, density, big, controller).screen)
                    }
                }
            }
        }
    }
}
