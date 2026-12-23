package com.pockethle.app

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import java.io.File
import java.io.InputStream
import java.util.UUID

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

// Native Receive and Export require a new path. Use only a known format suffix,
// never a device filename. Ask Android for a destination after native success.
internal suspend fun <T : Any> saveSyncDocument(
    cache: File,
    format: String,
    produce: suspend (File) -> Unit,
    choose: suspend () -> T?,
    write: (File, T) -> Unit
): Boolean {
    val file = File(cache, "actsync-${UUID.randomUUID()}.$format")
    try {
        produce(file)
        check(if (format == "mail") file.isDirectory else file.isFile) { "No output. Check ActSync status." }
        val destination = choose() ?: return false
        withContext(Dispatchers.IO) { write(file, destination) }
        return true
    } finally {
        withContext(NonCancellable + Dispatchers.IO) { file.deleteRecursively() }
    }
}

internal fun ContentResolver.writeSyncDocument(source: File, destination: Uri) {
    fun copy(file: File, uri: Uri) {
        file.inputStream().use { input ->
            checkNotNull(openOutputStream(uri)) { "Cannot save document." }.use { input.copyTo(it) }
        }
    }
    if (!source.isDirectory) return copy(source, destination)

    // .mail is a flat folder of EML files. Never merge with an existing folder.
    val parent = DocumentsContract.buildDocumentUriUsingTree(destination, DocumentsContract.getTreeDocumentId(destination))
    val folder = checkNotNull(DocumentsContract.createDocument(
        this, parent, DocumentsContract.Document.MIME_TYPE_DIR, "library.mail"
    )) { "Cannot create mail folder." }
    try {
        for (message in checkNotNull(source.listFiles())) {
            val uri = DocumentsContract.createDocument(this, folder, "message/rfc822", message.name)
            copy(message, checkNotNull(uri) { "Cannot create message." })
        }
    } catch (error: Exception) {
        runCatching { DocumentsContract.deleteDocument(this, folder) }
        throw error
    }
}
