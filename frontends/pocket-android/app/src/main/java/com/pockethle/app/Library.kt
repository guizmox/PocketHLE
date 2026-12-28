package com.pockethle.app

import android.content.Context
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.util.UUID

/**
 * Helpers to compute the on-device library root and copy ContentResolver
 * URIs to a real file on disk that the native crate can open with `fs`.
 */
object LibraryPaths {
    /**
     * Root directory of the local PocketHLE library. Sits under
     * the app's external files dir so users can browse/back-up
     * `library.json`, `config.json`, and the per-game `extracted/`
     * folders without root.
     */
    fun root(ctx: Context): String {
        val dir = ctx.getExternalFilesDir(null) ?: ctx.filesDir
        val library = File(dir, "library")
        if (!library.exists()) library.mkdirs()
        return library.absolutePath
    }

    internal fun readDocument(input: InputStream, limit: Int): ByteArray {
        val buffer = ByteArray(limit + 1)
        var used = 0
        while (used < buffer.size) {
            val count = input.read(buffer, used, buffer.size - used)
            if (count < 0) break
            require(count > 0) { "Document read failed" }
            used += count
        }
        require(used <= limit) { "Document exceeds ${limit / 1024} KiB" }
        return buffer.copyOf(used)
    }

    /** Keep the original extension, but never mix files from different picker requests. */
    internal fun <T> withCachedImport(
        cache: File,
        suggestedName: String,
        open: () -> InputStream,
        prepare: (File) -> T,
    ): T {
        val safe = suggestedName
            .lowercase()
            .replace(Regex("[^a-z0-9._-]"), "_")
            .ifEmpty { "import.cab" }
        require(safe != "." && safe != "..") { "Invalid document name" }
        val directory = File(cache, "import-${UUID.randomUUID()}")
        if (!directory.mkdir()) throw IOException("Cannot create import directory")
        val file = File(directory, safe)
        try {
            open().use { input -> file.outputStream().use { input.copyTo(it) } }
            return prepare(file)
        } finally {
            file.delete()
            directory.delete()
        }
    }
}
