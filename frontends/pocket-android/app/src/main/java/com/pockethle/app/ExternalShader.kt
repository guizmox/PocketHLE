package com.pockethle.app

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import java.io.InputStream

/** Read a single selected document. Never resolve a provider path or shader includes. */
internal object ExternalShader {
    data class Effect(val file: File, val code: String)

    private const val LIMIT = 16 * 1024
    private val filename = Regex("[A-Za-z0-9_-][A-Za-z0-9_ -]{0,63}\\.glsl", RegexOption.IGNORE_CASE)
    private val forbidden = Regex("""\b(for|while|do|discard|uniform|gl_FragDepth|out_color)\b""")

    private fun readBytes(input: InputStream): ByteArray {
        val buffer = ByteArray(LIMIT + 1)
        var used = 0
        while (used < buffer.size) {
            val count = input.read(buffer, used, buffer.size - used)
            if (count < 0) break
            require(count > 0) { "Document read failed" }
            used += count
        }
        require(used <= LIMIT) { "Shader exceeds 16 KiB" }
        return buffer.copyOf(used)
    }

    fun read(input: InputStream): String = validate(readBytes(input))

    private fun validate(bytes: ByteArray): String {
        val code = bytes.decodeToString(throwOnInvalidSequence = true)
            .removePrefix("\uFEFF").lineSequence().joinToString("\n") { it.substringBefore("//") }.trimEnd()
        val header = code.substringBefore('{')
        require(
            "pocketEffect" in header && ';' !in header && code.endsWith('}') &&
                code.count { it == '{' } == 1 && code.count { it == '}' } == 1 &&
                code.none { it.code !in 1..127 || it in "#\\[]" } &&
                "/*" !in code && !forbidden.containsMatchIn(code)
        ) { "Expected one PocketHLE pocketEffect function" }
        return code
    }

    private fun directory(root: String): File {
        val dir = File(File(root).canonicalFile, "shaders")
        require(dir.canonicalFile == dir) { "Invalid shader directory" }
        return dir
    }

    fun remove(root: String, name: String) {
        require(filename.matches(name)) { "Invalid shader name" }
        val file = File(directory(root), name)
        check(file.canonicalFile == file && file.isFile && file.delete()) { "Shader unavailable" }
    }

    fun files(root: String): List<File> {
        val dir = directory(root)
        if (!dir.exists()) return emptyList()
        return checkNotNull(dir.listFiles()) { "Shader directory unavailable" }
            .filter { filename.matches(it.name) && it.isFile && it.canonicalFile == it }
            .sortedBy { it.name.lowercase() }
    }

    fun importFile(resolver: ContentResolver, uri: Uri, root: String): String {
        val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: error("Missing filename")
        val source = resolver.openInputStream(uri)?.use(::readBytes) ?: error("Cannot open shader")
        return install(root, name, source)
    }

    internal fun install(root: String, name: String, source: ByteArray): String {
        require(source.size <= LIMIT)
        validate(source)
        require(filename.matches(name)) { "Use a simple .glsl filename" }
        val dir = directory(root)
        require(dir.isDirectory || dir.mkdir()) { "Shader directory unavailable" }
        val file = File(dir, name)
        require(file.createNewFile()) { "Shader already exists. Rename the file to keep both." }
        try {
            file.writeBytes(source)
        } catch (e: Exception) {
            file.delete()
            throw e
        }
        return name
    }
}
