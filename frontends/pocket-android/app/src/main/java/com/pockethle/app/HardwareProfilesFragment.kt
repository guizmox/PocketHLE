package com.pockethle.app

import android.os.Bundle
import android.view.View
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.lifecycle.lifecycleScope
import androidx.preference.Preference
import androidx.preference.PreferenceCategory
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

/** SAF owns the selected documents. The shared catalogue owns profile files and validation. */
class HardwareProfilesFragment : ScrollingTitlePreferenceFragment() {
    private lateinit var root: String
    private var pendingKind: String? = null
    private var pendingId: String? = null

    override fun onCreatePreferences(savedInstanceState: Bundle?, rootKey: String?) {
        root = LibraryPaths.root(requireContext())
        pendingKind = savedInstanceState?.getString("kind")
        pendingId = savedInstanceState?.getString("id")
        preferenceScreen = preferenceManager.createPreferenceScreen(requireContext())
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putString("kind", pendingKind)
        outState.putString("id", pendingId)
    }

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        if (pendingKind == null) refresh()
    }

    private val open = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val kind = pendingKind
        pendingKind = null
        if (uri == null || kind == null) return@registerForActivityResult refresh()
        val resolver = requireContext().contentResolver
        refresh("Profile imported. Restart PocketHLE to apply changes.") {
            val data = checkNotNull(resolver.openInputStream(uri)) { "Cannot read document" }
                .use { LibraryPaths.readDocument(it, 16 * 1024) }
            request("import", kind, data = data)
        }
    }

    private val create = registerForActivityResult(ActivityResultContracts.CreateDocument("application/toml")) { uri ->
        val kind = pendingKind
        val id = pendingId
        pendingKind = null
        pendingId = null
        if (uri == null || kind == null || id == null) return@registerForActivityResult refresh()
        val resolver = requireContext().contentResolver
        refresh("Profile exported.") {
            val data = request("export", kind, id).getString("text").toByteArray(Charsets.UTF_8)
            checkNotNull(resolver.openOutputStream(uri, "wt")) { "Cannot write document" }.use { it.write(data) }
        }
    }

    private fun request(action: String, kind: String = "", id: String = "", data: ByteArray? = null): JSONObject {
        val result = JSONObject(NativeBridge.hardwareProfiles(root, action, kind, id, data))
        check(!result.has("error")) { result.getString("error") }
        return result
    }

    private fun refresh(message: String? = null, operation: () -> Unit = {}) {
        preferenceScreen.isEnabled = false
        viewLifecycleOwner.lifecycleScope.launch {
            try {
                val files = withContext(Dispatchers.IO) {
                    operation()
                    request("list").getJSONArray("files")
                }
                showFiles(files)
                if (message != null) Toast.makeText(requireContext(), message, Toast.LENGTH_LONG).show()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                AlertDialog.Builder(requireContext()).setOnKeyListener(DialogMenuKeys())
                    .setTitle("Hardware profiles").setMessage(e.localizedMessage)
                    .setPositiveButton(android.R.string.ok) { _, _ ->
                        if (preferenceScreen.preferenceCount == 0) parentFragmentManager.popBackStack()
                    }.show()
            } finally {
                preferenceScreen.isEnabled = true
            }
        }
    }

    private fun showFiles(files: JSONArray) {
        preferenceScreen.removeAll()
        val groups = List(files.length()) { files.getJSONObject(it) }.groupBy { it.getString("kind") }
        for ((kind, label) in listOf("cpu" to "CPU", "gpu" to "GPU", "devices" to "Device")) {
            val group = PreferenceCategory(requireContext()).apply { title = label }
            preferenceScreen.addPreference(group)
            group.addPreference(Preference(requireContext()).apply {
                title = "Import ${if (kind == "devices") "device" else label}"
                summary = "Choose a TOML file with a unique ID."
                setOnPreferenceClickListener {
                    pendingKind = kind
                    open.launch(arrayOf("*/*"))
                    true
                }
            })
            for (file in groups[kind].orEmpty()) {
                group.addPreference(Preference(requireContext()).apply {
                    title = file.getString("name")
                    if (kind == "devices") summary = file.getString("id")
                    setOnPreferenceClickListener { actions(file); true }
                })
            }
        }
    }

    private fun actions(file: JSONObject) {
        val kind = file.getString("kind")
        val id = file.getString("id")
        val name = file.getString("name")
        val reset = file.getBoolean("builtin")
        val action = if (reset) "Reset" else "Delete"
        val warning = file.getString("warning")
        AlertDialog.Builder(requireContext()).setOnKeyListener(DialogMenuKeys())
            .setTitle(name)
            .setItems(arrayOf("Export", action)) { _, index ->
                if (index == 0) {
                    pendingKind = kind
                    pendingId = id
                    create.launch("$kind-$id.toml")
                } else {
                    AlertDialog.Builder(requireContext()).setOnKeyListener(DialogMenuKeys())
                        .setTitle(if (reset) "Restore $id to its original settings?" else "Delete $id?")
                        .setMessage(listOf(warning, "Restart PocketHLE to apply changes.")
                            .filter { it.isNotBlank() }.joinToString("\n\n"))
                        .setNegativeButton(android.R.string.cancel, null)
                        .setPositiveButton(action) { _, _ ->
                            refresh("Restart PocketHLE to apply changes.") { request("delete", kind, id) }
                        }.show()
                }
            }.show()
    }
}
