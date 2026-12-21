package com.pockethle.app

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import java.io.File
import java.io.InputStream

internal suspend fun ContentResolver.syncDocument(uri: Uri, send: Boolean): SyncDocument =
    withContext(Dispatchers.IO) {
        val columns = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        query(uri, columns, null, null, null)?.use { cursor ->
            check(cursor.moveToFirst()) { "Document unavailable." }
            val name = cursor.getString(cursor.getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME))
            val size = cursor.getColumnIndex(OpenableColumns.SIZE)
            SyncDocument(name.orEmpty(), if (size >= 0 && !cursor.isNull(size)) cursor.getLong(size) else null, send)
        } ?: error("Cannot read document information.")
    }

internal class SyncDocument(val name: String, private val size: Long?, send: Boolean) {
    private val limitMiB = if (send) 16 else 8
    private val suffix = if (send) ".tmp" else "." + name.substringAfterLast('.', "").lowercase()

    init {
        require(name.isNotBlank() && name != "." && name != ".." && name.none { it in "/\\:" || it.isISOControl() }) {
            "Invalid document name."
        }
        require(send || suffix in setOf(".vcf", ".ics", ".eml")) { "Choose a .vcf, .ics or .eml file." }
        if (size != null) checkSize(size)
    }

    private fun checkSize(bytes: Long) {
        require(bytes <= limitMiB * 1024 * 1024) { "File exceeds the $limitMiB MiB limit." }
    }

    // Only the format suffix crosses into the host path. Providers may omit or misreport size.
    suspend fun stage(cache: File, open: () -> InputStream, consume: suspend (File) -> Unit) =
        withContext(Dispatchers.IO) {
            val file = File.createTempFile("actsync-", suffix, cache)
            try {
                open().use { input ->
                    file.outputStream().use { output ->
                        val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
                        var total = 0L
                        while (true) {
                            ensureActive()
                            val count = input.read(buffer)
                            if (count < 0) break
                            check(count > 0) { "Document read failed." }
                            total += count
                            checkSize(total)
                            output.write(buffer, 0, count)
                        }
                        check(size == null || size < 0 || total == size) { "Document size changed. Try again." }
                    }
                }
                ensureActive()
                consume(file)
            } finally {
                file.delete()
            }
        }
}
