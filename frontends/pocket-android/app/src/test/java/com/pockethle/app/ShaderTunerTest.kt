package com.pockethle.app

import org.junit.Assert.*
import org.junit.Test

class ShaderTunerTest {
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
