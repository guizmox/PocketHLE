package com.pockethle.app

import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import java.io.InputStream

/** Read only explicitly selected documents. Never resolve a path through a provider. */
internal object ExternalShader {
    data class Effect(val file: File, val code: String, val preset: LibretroPreset? = null)

    private const val LIMIT = 16 * 1024
    private val filename = Regex("[A-Za-z0-9_-][A-Za-z0-9_ -]{0,63}\\.glslp?", RegexOption.IGNORE_CASE)
    private val forbidden = Regex("""\b(for|while|do|discard|uniform|gl_FragDepth|out_color)\b""")

    private fun readBytes(input: InputStream, limit: Int = LIMIT): ByteArray {
        val buffer = ByteArray(limit + 1)
        var used = 0
        while (used < buffer.size) {
            val count = input.read(buffer, used, buffer.size - used)
            if (count < 0) break
            require(count > 0) { "Document read failed" }
            used += count
        }
        require(used <= limit) { "Shader file exceeds ${limit / 1024} KiB" }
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

    private fun copyPath(file: File) = File(file.parentFile, ".sources/${file.name}.glsl")

    fun available(file: File): Boolean {
        fun regular(f: File) = f.isFile && f.canonicalFile == f
        return regular(file) && (!file.name.endsWith(".glslp", true) || regular(copyPath(file)))
    }

    fun load(file: File): Effect {
        require(available(file)) { "Shader unavailable" }
        if (!file.name.endsWith(".glslp", true)) return Effect(file, file.inputStream().use(::read))
        val preset = LibretroPreset.parse(file.inputStream().use { readBytes(it) })
        require(preset.source == ".sources/${file.name}.glsl") { "Reimport the preset" }
        val bytes = copyPath(file).inputStream().use { readBytes(it, LibretroPreset.MAX_SOURCE) }
        return Effect(file, LibretroPreset.code(bytes), preset)
    }

    fun remove(root: String, name: String) {
        require(filename.matches(name)) { "Invalid shader name" }
        val file = File(directory(root), name)
        check(file.canonicalFile == file && file.isFile && file.delete()) { "Shader unavailable" }
        if (name.endsWith(".glslp", true)) {
            val copy = copyPath(file)
            if (copy.canonicalFile == copy && copy.isFile) copy.delete()
        }
    }

    fun files(root: String): List<File> {
        val dir = directory(root)
        if (!dir.exists()) return emptyList()
        return checkNotNull(dir.listFiles()) { "Shader directory unavailable" }
            .filter { filename.matches(it.name) && it.isFile && it.canonicalFile == it }
            .sortedBy { it.name.lowercase() }
    }

    data class Document(val name: String, val bytes: ByteArray)

    fun document(resolver: ContentResolver, uri: Uri, pass: Boolean): Document {
        val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: error("Missing filename")
        val limit = if (pass) LibretroPreset.MAX_SOURCE else LIMIT
        val bytes = resolver.openInputStream(uri)?.use { readBytes(it, limit) } ?: error("Cannot open shader")
        return Document(name, bytes)
    }

    fun install(root: String, name: String, source: ByteArray, pass: Document? = null): String {
        require(source.size <= LIMIT)
        require(filename.matches(name)) { "Use a simple .glsl or .glslp filename" }
        val dir = directory(root)
        require(dir.isDirectory || dir.mkdir()) { "Shader directory unavailable" }
        val file = File(dir, name)
        if (name.endsWith(".glslp", true)) {
            val preset = LibretroPreset.parse(source)
            require(pass != null && pass.name == preset.source.substringAfterLast('/')) { "Select ${preset.source}" }
            LibretroPreset.code(pass.bytes)
            val copy = copyPath(file)
            val folder = checkNotNull(copy.parentFile)
            require(folder.canonicalFile == folder && (folder.isDirectory || folder.mkdir()))
            val descriptor = "shaders = 1\nshader0 = \".sources/$name.glsl\"\nfilter_linear0 = ${preset.linear}\n"
            writeNew(copy, pass.bytes)
            try {
                writeNew(file, descriptor.toByteArray())
            } catch (e: Exception) {
                copy.delete()
                throw e
            }
        } else {
            validate(source)
            writeNew(file, source)
        }
        return name
    }

    private fun writeNew(file: File, source: ByteArray) {
        require(file.createNewFile()) { "Shader already exists. Rename the file to keep both." }
        try {
            file.writeBytes(source)
        } catch (e: Exception) {
            file.delete()
            throw e
        }
    }
}
