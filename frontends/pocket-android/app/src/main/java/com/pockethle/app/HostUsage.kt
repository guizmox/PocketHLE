package com.pockethle.app

import android.os.Process
import java.io.File
import java.io.IOException
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlin.math.roundToInt

/** Sample off the UI/GL threads. No Activity references or privileged access. */
internal class HostUsage : AutoCloseable {
    private val worker = Executors.newSingleThreadScheduledExecutor { Thread(it, "host-usage") }
    private var lastTime = System.nanoTime()
    private var lastCpu = Process.getElapsedCpuTime()
    private val cores = Runtime.getRuntime().availableProcessors().coerceAtLeast(1)
    private val status = File("/proc/self/status")
    private val counters by lazy { gpuCounters().filter { it.canRead() } }

    @Volatile var label = "CPU N/A\nGPU N/A\nRAM N/A"
        private set

    init {
        worker.scheduleWithFixedDelay(::sample, 1, 1, TimeUnit.SECONDS)
    }

    private fun sample() {
        val now = System.nanoTime()
        val cpu = Process.getElapsedCpuTime()
        val percent = cpuPercent(cpu - lastCpu, now - lastTime, cores)
        lastTime = now
        lastCpu = cpu
        val busy = counters.firstNotNullOfOrNull { file ->
            readCounter(file)?.let { gpuPercent(it, file.name == "gpubusy") }
        }
        val ram = readCounter(status)?.let(::residentMiB)?.let { "$it MiB" } ?: "N/A"
        label = "CPU ${percent?.let { "$it%" } ?: "N/A"}\nGPU ${busy?.let { "$it%" } ?: "N/A"}\nRAM $ram"
    }

    override fun close() {
        worker.shutdownNow()
    }

    private fun gpuCounters(): List<File> {
        val drivers = try {
            File("/sys/class/devfreq").listFiles().orEmpty()
        } catch (_: SecurityException) {
            emptyArray<File>()
        }
        return listOf(
            File("/sys/class/kgsl/kgsl-3d0/gpu_busy_percentage"),
            File("/sys/class/kgsl/kgsl-3d0/gpubusy"),
            File("/sys/class/drm/card0/device/gpu_busy_percent"),
        ) + drivers.filter { it.name.contains("gpu", ignoreCase = true) }.map { File(it, "load") }
    }

    private fun readCounter(file: File): String? = try {
        file.readText()
    } catch (_: IOException) {
        null
    } catch (_: SecurityException) {
        null
    }

    companion object {
        internal fun residentMiB(status: String): Long? {
            val line = status.lineSequence().firstOrNull { it.startsWith("VmRSS:") } ?: return null
            if (!line.endsWith(" kB")) return null
            val kib = line.removePrefix("VmRSS:").removeSuffix(" kB").trim().toLongOrNull() ?: return null
            if (kib < 0) return null
            return kib / 1024 + if (kib % 1024 >= 512) 1 else 0
        }

        internal fun cpuPercent(cpuMs: Long, elapsedNs: Long, cores: Int): Int? {
            if (cpuMs < 0 || elapsedNs <= 0 || cores <= 0) return null
            return (cpuMs * 100_000_000.0 / elapsedNs / cores).roundToInt().coerceIn(0, 100)
        }

        internal fun gpuPercent(raw: String, ratio: Boolean): Int? {
            val value = raw.trim()
            if (!ratio) return value.substringBefore('%').trim().toIntOrNull()?.takeIf { it in 0..100 }
            val fields = value.split(Regex("\\s+"))
            if (fields.size != 2) return null
            val busy = fields[0].toLongOrNull() ?: return null
            val total = fields[1].toLongOrNull() ?: return null
            if (total <= 0 || busy !in 0..total) return null
            return (100.0 * busy / total).roundToInt()
        }
    }
}
