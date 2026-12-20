package com.pockethle.app

import android.app.Application
import android.net.Uri
import android.provider.OpenableColumns
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.MutableLiveData
import androidx.lifecycle.viewModelScope
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

/** Keeps prepared data and the pending confirmation across Activity recreation. */
class AddDataModel(application: Application) : AndroidViewModel(application) {
    private enum class WriteMode(val nativeId: Int) {
        NO_OVERWRITE(0), MERGE(1), REPLACE_FOLDER(2)
    }

    enum class Destination(val nativeId: Int, val label: String) {
        APPLICATION_FOLDER(0, "Application Folder"),
        MY_DOCUMENTS(1, "My Documents"),
        DEVICE_ROOT(2, "Device Root"),
        SD_CARD(3, "SD Card"),
        FLASH_DISK(4, "Flash Disk"),
        FLASH_DISK2(5, "Flash Disk2"),
        WINDOWS(6, "Windows");

        companion object {
            fun options(game: GameEntry): List<Destination> = when {
                game.isGizmondoShell -> listOf(FLASH_DISK2, FLASH_DISK, WINDOWS, SD_CARD)
                game.isGizmondo -> listOf(APPLICATION_FOLDER, MY_DOCUMENTS, SD_CARD)
                else -> listOf(APPLICATION_FOLDER, MY_DOCUMENTS, DEVICE_ROOT)
            }
        }
    }

    sealed class Step {
        data object Idle : Step()
        data object Busy : Step()
        data class Destination(val uri: Uri, val name: String, val gameId: String) : Step()
        data class Folder(
            val source: Destination,
            val destination: AddDataModel.Destination,
            val path: String,
            val children: List<String>
        ) : Step()
        data class NewFolder(val parent: Folder) : Step()
        data class Zip(val folder: Folder) : Step()
        data class Executable(val paths: List<String>) : Step()
        data class Overwrite(val folder: String, val paths: List<String>, val canReplaceFolder: Boolean) : Step()
        data class Notice(val success: Boolean, val message: String, val launchOptions: JSONObject? = null) : Step()
    }

    val step = MutableLiveData<Step>(Step.Idle)
    private val root = LibraryPaths.root(application)
    private var overwrite: Step.Overwrite? = null
    private var executables: List<String> = emptyList()
    private var executable = ""
    @Volatile private var token: Long? = null
    @Volatile private var cleared = false

    fun select(uri: Uri, gameId: String) {
        if (step.value != Step.Idle) return
        step.value = Step.Busy
        viewModelScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val ctx = getApplication<Application>()
                    val name = ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                        if (it.moveToFirst()) it.getString(it.getColumnIndexOrThrow(OpenableColumns.DISPLAY_NAME)) else null
                    } ?: error("Could not read the selected filename")
                    require(name.isNotBlank()) { "Missing filename" }
                    name
                }
            }
            result.fold(onSuccess = { name ->
                step.value = Step.Destination(uri, name, gameId)
            }, onFailure = { notice(it) })
        }
    }

    fun chooseDestination(destination: Destination) {
        val source = step.value as? Step.Destination ?: return
        browse(source, destination, "")
    }

    fun chooseFolder(path: String) {
        val folder = step.value as? Step.Folder ?: return
        browse(folder.source, folder.destination, path)
    }

    fun newFolder() {
        val folder = step.value as? Step.Folder ?: return
        step.value = Step.NewFolder(folder)
    }

    fun finishFolder(name: String?) {
        val parent = (step.value as? Step.NewFolder)?.parent ?: return
        if (name.isNullOrBlank()) step.value = parent
        else browse(parent.source, parent.destination, parent.path, name.trim())
    }

    private fun browse(source: Step.Destination, destination: Destination, path: String, create: String? = null) {
        step.value = Step.Busy
        viewModelScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val json = checked(NativeBridge.browseGameDataFolders(
                        root, source.gameId, destination.nativeId, path, create
                    ))
                    val folders = json.getJSONArray("folders")
                    Step.Folder(source, destination, json.getString("path"),
                        List(folders.length()) { folders.getString(it) })
                }
            }
            result.fold(
                onSuccess = { step.value = it },
                onFailure = { notice(it) }
            )
        }
    }

    fun useFolder() {
        val folder = step.value as? Step.Folder ?: return
        if (folder.source.name.endsWith(".zip", ignoreCase = true)) {
            step.value = Step.Zip(folder)
        } else {
            prepare(folder, false)
        }
    }

    fun chooseZip(extract: Boolean) {
        val choice = step.value as? Step.Zip ?: return
        prepare(choice.folder, extract)
    }

    private fun prepare(folder: Step.Folder, extract: Boolean) {
        val source = folder.source
        step.value = Step.Busy
        viewModelScope.launch {
            // Finish native staging even if the Activity is closed, then release
            // its token. A cancelled coroutine must not leak a temporary tree.
            val result = withContext(Dispatchers.IO + NonCancellable) {
                runCatching {
                    val ctx = getApplication<Application>()
                    val cache = File.createTempFile("add-data-", ".tmp", ctx.cacheDir)
                    try {
                        ctx.contentResolver.openInputStream(source.uri)?.use { input ->
                            cache.outputStream().use { input.copyTo(it) }
                        } ?: error("Could not open the selected file")
                        val json = checked(NativeBridge.prepareGameData(
                            root, source.gameId, cache.absolutePath, source.name, extract,
                            folder.destination.nativeId, folder.path
                        ))
                        val prepared = json.getString("token").toLong()
                        token = prepared
                        if (cleared) { NativeBridge.cancelGameData(root, prepared); token = null }
                        json
                    } finally { cache.delete() }
                }
            }
            result.fold(onSuccess = { json ->
                fun strings(key: String): List<String> {
                    val array = json.getJSONArray(key)
                    return List(array.length()) { array.getString(it) }
                }
                overwrite = strings("conflicts").takeIf { it.isNotEmpty() }?.let {
                    Step.Overwrite(json.getString("folder_label"), it, json.getBoolean("can_replace_folder"))
                }
                executables = strings("executables")
                executable = ""
                if (executables.isNotEmpty()) step.value = Step.Executable(executables)
                else confirmData()
            }, onFailure = { notice(it) })
        }
    }

    fun chooseExecutable(path: String?) {
        if (step.value !is Step.Executable || (path != null && path !in executables)) return
        executable = path.orEmpty()
        confirmData()
    }

    private fun confirmData() {
        val prompt: Step.Overwrite = overwrite ?: return commit(WriteMode.NO_OVERWRITE)
        step.value = prompt
    }

    fun confirmOverwrite() {
        if (step.value is Step.Overwrite) commit(WriteMode.MERGE)
    }

    fun confirmReplaceFolder() {
        if ((step.value as? Step.Overwrite)?.canReplaceFolder == true) commit(WriteMode.REPLACE_FOLDER)
    }

    private fun commit(mode: WriteMode) {
        val prepared = token ?: return
        token = null
        step.value = Step.Busy
        viewModelScope.launch {
            val result = withContext(Dispatchers.IO + NonCancellable) {
                runCatching { checked(NativeBridge.commitGameData(root, prepared, mode.nativeId, executable)) }
            }
            result.fold(onSuccess = { data ->
                val destination = data.getString("destination")
                step.value = Step.Notice(
                    true,
                    "Data added successfully.\n\nFiles were placed in:\n$destination",
                    data.optJSONObject("launch_options")
                )
            }, onFailure = { notice(it) })
        }
    }

    fun cancel() {
        if (step.value == Step.Busy) return
        token?.let { NativeBridge.cancelGameData(root, it) }
        token = null
        overwrite = null
        executables = emptyList()
        executable = ""
        step.value = Step.Idle
    }

    private fun checked(raw: String): JSONObject = JSONObject(raw).also {
        check(it.optBoolean("ok", false)) { it.optString("error", "Could not add data") }
    }

    private fun notice(error: Throwable) {
        step.value = Step.Notice(false, error.message ?: "Could not add data")
    }

    override fun onCleared() {
        cleared = true
        token?.let { NativeBridge.cancelGameData(root, it) }
        token = null
        super.onCleared()
    }
}
