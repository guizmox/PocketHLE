package com.pockethle.app

import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.IOException

class SyncDocumentTest {
    @get:Rule val cache = TemporaryFolder()

    @Test fun rejectsPathsAndUnsupportedImports() {
        for (name in listOf("", ".", "..", "../file", "a\\b", "C:file", "a\u0000b")) {
            assertThrows(IllegalArgumentException::class.java) { SyncDocument(name, null, send = true) }
        }
        assertThrows(IllegalArgumentException::class.java) { SyncDocument("backup.zip", null, send = false) }
    }

    @Test fun keepsOnlyFormatAndWaitsForReader() = runBlocking {
        val bytes = "Zoé".toByteArray()
        for (ext in listOf("vcf", "ics", "eml")) {
            val name = "private." + ext.uppercase()
            SyncDocument(name, null, send = false).stage(cache.root, { bytes.inputStream() }) {
                delay(1)
                assertEquals(ext, it.extension)
                assertTrue(!it.name.contains("private"))
                assertArrayEquals(bytes, it.readBytes())
            }
            assertTrue(cache.root.listFiles()!!.isEmpty())
        }
    }

    @Test fun enforcesLimitsEvenWithoutProviderSize() {
        val limit = 8 * 1024 * 1024
        val bytes = ByteArray(limit + 1)
        assertThrows(IllegalArgumentException::class.java) {
            SyncDocument("data", 2L * limit + 1, send = true)
        }
        assertThrows(IllegalArgumentException::class.java) {
            runBlocking {
                SyncDocument("data.vcf", null, send = false).stage(cache.root, { bytes.inputStream() }) {
                    error("Oversized file submitted")
                }
            }
        }
        runBlocking {
            SyncDocument("data", bytes.size.toLong(), send = true).stage(cache.root, { bytes.inputStream() }) {
                assertEquals(bytes.size.toLong(), it.length())
            }
        }
        assertTrue(cache.root.listFiles()!!.isEmpty())
    }

    @Test fun cleansUpOnShortReadAndSubmissionFailure() {
        assertThrows(IllegalStateException::class.java) {
            runBlocking {
                SyncDocument("data.ics", 10, send = false).stage(cache.root, { "abc".byteInputStream() }) {
                    throw AssertionError("Truncated file submitted")
                }
            }
        }
        assertThrows(IOException::class.java) {
            runBlocking {
                SyncDocument("data", null, send = true).stage(cache.root, { "abc".byteInputStream() }) {
                    throw IOException("Transfer failed")
                }
            }
        }
        assertTrue(cache.root.listFiles()!!.isEmpty())
    }
}
