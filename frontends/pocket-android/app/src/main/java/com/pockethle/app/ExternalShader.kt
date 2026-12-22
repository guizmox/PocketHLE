package com.pockethle.app

import android.content.ContentResolver
import android.content.res.AssetManager
import android.net.Uri
import android.provider.OpenableColumns
import java.io.File
import java.io.InputStream

/** Read only explicitly selected documents. Never resolve a path through a provider. */
internal object ExternalShader {
    data class Effect(val file: File, val code: String, val preset: LibretroPreset? = null,
                      val values: Map<String, Float> = emptyMap())

    private const val LIMIT = 16 * 1024
    private const val PACK_LIMIT = 384 * 1024 // pocket_gles::gpu::pack::LIMIT
    private const val ZIP_LIMIT = 128 * 1024 * 1024
    private fun fileLimit(name: String) = if (isPack(name)) PACK_LIMIT else LIMIT
    private val filename = Regex("[A-Za-z0-9_-][A-Za-z0-9_ -]{0,63}\\.(?:[gG][lL][sS][lL][pP]?|[pP][hH][gG][fF][xX])")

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

    fun read(input: InputStream): String = NativeBridge.validateShaderFile(readBytes(input), false)

    private fun directory(root: String): File {
        val dir = File(File(root).canonicalFile, "shaders")
        require(dir.canonicalFile == dir) { "Invalid shader directory" }
        return dir
    }

    private fun copyPath(file: File, index: Int): File {
        val suffix = if (index == 0) "" else ".$index"
        return File(file.parentFile, ".sources/${file.name}$suffix.glsl")
    }

    // The @ namespace is never accepted by the file importer.
    fun essentials(assets: AssetManager): List<String> =
        assets.list("essentials").orEmpty().filter { it.endsWith(".glslp") }.sortedWith(compareBy({ it.endsWith(" Depth.glslp") }, { it }))
            .map { "@$it" }

    fun load(root: String, name: String, values: Map<String, Float> = emptyMap(),
             assets: AssetManager? = null): Effect {
        if (name.startsWith("@")) {
            require(assets != null && name in essentials(assets)) { "Unknown built-in preset" }
            val bytes = assets.open("essentials/${name.drop(1)}").use { readBytes(it) }
            val sources = LibretroPreset.parse(bytes).passes.map { pass ->
                assets.open("essentials/${pass.source}").use { readBytes(it, LibretroPreset.MAX_SOURCE) }
            }
            return Effect(File(name), "", LibretroPreset.parse(bytes, name, sources), values)
        }
        require(filename.matches(name)) { "Invalid shader name" }
        val file = File(directory(root), name)
        require(file.isFile && file.canonicalFile == file) { "Shader unavailable" }
        if (!file.name.endsWith(".glslp", true)) return Effect(file, file.inputStream().use(::read))
        val bytes = file.inputStream().use { readBytes(it) }
        val sources = LibretroPreset.parse(bytes).passes.mapIndexed { index, pass ->
            val copy = copyPath(file, index)
            require(pass.source == ".sources/${copy.name}" && copy.isFile && copy.canonicalFile == copy) {
                "Missing or invalid shader pass ${index + 1}"
            }
            copy.inputStream().use { readBytes(it, LibretroPreset.MAX_SOURCE) }
        }
        return Effect(file, "", LibretroPreset.parse(bytes, file.name, sources), values)
    }

    fun importZip(root: String, cache: File, input: InputStream): String {
        val temp = File.createTempFile("pack", ".zip", cache)
        try {
            temp.outputStream().use { out ->
                val buffer = ByteArray(65536)
                var remaining = ZIP_LIMIT
                while (true) {
                    val n = input.read(buffer)
                    if (n < 0) break
                    require(n in 1..remaining) { "Invalid read or ZIP exceeds ${ZIP_LIMIT / (1024 * 1024)} MiB" }
                    out.write(buffer, 0, n)
                    remaining -= n
                }
            }
            return NativeBridge.importShaderArchive(root, temp.path)
        } finally { temp.delete() }
    }

    fun export(root: String, name: String, cache: File, output: java.io.OutputStream, game: String? = null) {
        val temp = File.createTempFile("pack", ".zip", cache)
        check(temp.delete())
        try {
            if (game == null) NativeBridge.exportShaderItem(root, name, temp.path)
            else NativeBridge.exportCompletePack(root, game, name.removeSuffix(".zip"), temp.path)
            temp.inputStream().use { it.copyTo(output) }
        } finally { temp.delete() }
    }

    fun remove(root: String, name: String) = NativeBridge.removeShaderItem(root, name)

    fun isPack(name: String) = name.endsWith(".phgfx", true)

    fun files(root: String, gameId: String? = null): List<File> {
        val dir = directory(root)
        if (!dir.exists()) return emptyList()
        return checkNotNull(dir.listFiles()) { "Shader directory unavailable" }
            .filter { filename.matches(it.name) && it.isFile && it.canonicalFile == it }
            .filter { file ->
                gameId == null || !isPack(file.name) || runCatching {
                    file.inputStream().use { NativeBridge.graphicsPackTarget(readBytes(it, PACK_LIMIT)) } == gameId
                }.getOrDefault(false)
            }
            .sortedBy { it.name.lowercase() }
    }

    data class Document(val name: String, val bytes: ByteArray)

    private fun checkImportName(name: String) {
        require(!name.endsWith(".zip", true)) { "Extract the archive first, then select a .glslp preset." }
        require(filename.matches(name)) { "Use 1–64 ASCII letters, digits, spaces, _ or - before .glsl, .glslp or .phgfx. No leading space." }
    }

    fun documentName(resolver: ContentResolver, uri: Uri): String {
        val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: error("Missing filename")
        return name
    }

    fun document(resolver: ContentResolver, uri: Uri, pass: Boolean, name: String = documentName(resolver, uri)): Document {
        if (!pass) checkImportName(name)
        val limit = if (pass) LibretroPreset.MAX_SOURCE else fileLimit(name)
        val bytes = resolver.openInputStream(uri)?.use { readBytes(it, limit) } ?: error("Cannot open shader")
        return Document(name, bytes)
    }

    fun install(root: String, name: String, source: ByteArray, documents: List<Document> = emptyList()): String {
        require(source.size <= fileLimit(name)) { "File exceeds ${fileLimit(name) / 1024} KiB" }
        checkImportName(name)
        val dir = directory(root)
        require(dir.isDirectory || dir.mkdir()) { "Shader directory unavailable" }
        val file = File(dir, name)
        if (name.endsWith(".glslp", true)) {
            val passes = LibretroPreset.parse(source).passes
            val paths = passes.map { it.source }.distinct()
            require(paths.size == documents.size) { "Incomplete preset. Select each requested .glsl file from the extracted pack." }
            val inputs = paths.zip(documents).associate { (path, document) ->
                require(document.name == path.substringAfterLast('/')) { "Expected $path. Select the matching source from the extracted pack." }
                path to document.bytes
            }
            val sources = passes.map { inputs.getValue(it.source) }
            val preset = LibretroPreset.parse(source, name, sources)
            val folder = File(dir, ".sources")
            require(folder.canonicalFile == folder && (folder.isDirectory || folder.mkdir()))
            val created = mutableListOf<File>()
            try {
                sources.forEachIndexed { index, bytes ->
                    val copy = copyPath(file, index)
                    writeNew(copy, bytes)
                    created.add(copy)
                }
                writeNew(file, preset.descriptor.toByteArray())
            } catch (e: Exception) {
                created.forEach { it.delete() }
                throw e
            }
        } else {
            if (isPack(name)) {
                require(!File(dir, "$name.textures").exists()) { "Pack texture directory already exists" }
            }
            NativeBridge.validateShaderFile(source, isPack(name))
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
