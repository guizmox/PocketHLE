package com.pockethle.app

import org.junit.Assert.*
import org.junit.Test

class ShaderTunerTest {
    @Test fun landscapeReservesEqualSidesAndNarrowWindowsKeepTheFullWidth() {
        for (density in listOf(1f, 2.625f, 3f)) {
            for ((w, h) in listOf(2400 to 924, 1080 to 2019, 1281 to 720, 480 to 300)) {
                val screen = tuningViewport(w, h, density)
                assertTrue(screen.w > 0 && screen.h > 0)
                assertEquals(w, screen.x * 2 + screen.w)
                if (w < h || w < 560 * density) {
                    assertEquals(w, screen.w)
                    assertTrue(screen.h in h / 2 until h)
                } else {
                    assertEquals(h, screen.h)
                    assertTrue(screen.x >= 139 * density)
                }
            }
        }
    }
}
