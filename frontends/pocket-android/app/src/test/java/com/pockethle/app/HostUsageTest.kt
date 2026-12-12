package com.pockethle.app

import org.junit.Assert.*
import org.junit.Test

class HostUsageTest {
    @Test fun memoryUsesCurrentResidentPagesOnly() {
        assertEquals(129L, HostUsage.residentMiB("VmSize: 999999 kB\nVmHWM: 262144 kB\nVmRSS:\t131584 kB\n"))
        assertNull(HostUsage.residentMiB("VmHWM: 65536 kB"))
        assertNull(HostUsage.residentMiB("VmRSS: -1 kB"))
        assertNull(HostUsage.residentMiB("VmRSS: 123 bytes"))
    }

    @Test fun processTimeIsNormalizedAcrossCores() {
        assertEquals(25, HostUsage.cpuPercent(1000, 1_000_000_000L, 4))
        assertEquals(100, HostUsage.cpuPercent(4100, 1_000_000_000L, 4))
        assertNull(HostUsage.cpuPercent(0, 0, 4))
    }

    @Test fun unavailableGpuIsDifferentFromIdle() {
        assertEquals(0, HostUsage.gpuPercent("0 %", false))
        assertEquals(36, HostUsage.gpuPercent("36% 450000000", false))
        assertEquals(75, HostUsage.gpuPercent("  30   40\n", true))
        assertNull(HostUsage.gpuPercent("0 0", true))
        assertNull(HostUsage.gpuPercent("110", false))
        assertNull(HostUsage.gpuPercent("", false))
    }

    @Test fun badgesFollowTheImageInsideTheSurface() {
        val landscape = renderedDisplayRect(1000, 800, 320, 240, 320, 240, 0)
        assertEquals(DisplayRect(36, 66, 948, 708), landscape.overlayBounds(10, 20, 6))
        val rotated = renderedDisplayRect(1000, 800, 320, 240, 320, 240, 90)
        assertEquals(DisplayRect(266, 86, 468, 628), rotated.overlayBounds(0, 0, 6))
        val full = renderedDisplayRect(1920, 1080, 320, 240, 320, 240, 0, true, true)
        assertEquals(DisplayRect(246, 6, 1428, 1068), full.overlayBounds(0, 0, 6))
    }
}
