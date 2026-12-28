package com.pockethle.app

import java.io.IOException
import java.io.InputStream
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class LibraryPathsTest {
    @get:Rule val cache = TemporaryFolder()

    @Test
    fun concurrentImportsKeepSeparateFilesAndCleanUp() {
        LibraryPaths.withCachedImport(cache.root, "Game.EXE", { "a".byteInputStream() }) { first ->
            LibraryPaths.withCachedImport(cache.root, "game.exe", { "b".byteInputStream() }) { second ->
                assertEquals("game.exe", second.name)
                assertEquals("a", first.readText())
                assertEquals("b", second.readText())
            }
            assertEquals("a", first.readText())
        }
        assertEquals(0, cache.root.listFiles()!!.size)
    }

    @Test
    fun boundedDocumentsRejectTruncationAndNonProgressingProviders() {
        val limit = 16 * 1024
        val bytes = ByteArray(limit) { it.toByte() }
        org.junit.Assert.assertArrayEquals(bytes, LibraryPaths.readDocument(bytes.inputStream(), limit))
        assertThrows(IllegalArgumentException::class.java) {
            LibraryPaths.readDocument(bytes.copyOf(limit + 1).inputStream(), limit)
        }
        val stalled = object : InputStream() {
            override fun read(): Int = error("Expected a bulk read")
            override fun read(buffer: ByteArray, offset: Int, length: Int): Int = 0
        }
        assertThrows(IllegalArgumentException::class.java) { LibraryPaths.readDocument(stalled, limit) }
    }

    @Test
    fun failuresLeaveNoPartialImport() {
        val broken = object : InputStream() {
            override fun read(): Int = throw IOException("provider unavailable")
        }
        assertThrows(IOException::class.java) {
            LibraryPaths.withCachedImport(cache.root, "data.zip", { broken }) { error("unexpected prepare") }
        }
        assertThrows(IOException::class.java) {
            LibraryPaths.withCachedImport(cache.root, "data.zip", { "data".byteInputStream() }) {
                throw IOException("invalid archive")
            }
        }
        assertEquals(0, cache.root.listFiles()!!.size)
    }
}
