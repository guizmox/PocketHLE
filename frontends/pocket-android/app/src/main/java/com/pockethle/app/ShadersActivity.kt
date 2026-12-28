package com.pockethle.app

import android.os.Bundle
import androidx.activity.result.contract.ActivityResultContracts
import kotlinx.coroutines.CancellationException
import androidx.preference.PreferenceCategory
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.widget.Toolbar
import androidx.lifecycle.lifecycleScope
import androidx.preference.ListPreference
import androidx.preference.Preference
import org.json.JSONObject
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class ShadersActivity : HostKeyActivity() {
    companion object {
        const val CAN_TUNE = "can_tune"
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        title = "Shaders"
        setMenuContent(R.layout.activity_settings)
        setSupportActionBar(findViewById<Toolbar>(R.id.toolbar))
        supportActionBar?.setDisplayHomeAsUpEnabled(true)
        if (savedInstanceState == null) {
            supportFragmentManager.beginTransaction()
                .replace(R.id.preferences_container, ShadersFragment())
                .commit()
        }
    }

    override fun onSupportNavigateUp(): Boolean {
        finish()
        return true
    }

    class ShadersFragment : ScrollingTitlePreferenceFragment() {
        private lateinit var rootDir: String
        private var descriptor: ExternalShader.Document? = null
        private val sourceUris = arrayListOf<String>()

        override fun onSaveInstanceState(outState: Bundle) {
            super.onSaveInstanceState(outState)
            outState.putString("export", exporting)
            descriptor?.let {
                outState.putStringArrayList("sourceUris", ArrayList(sourceUris))
                outState.putString("presetName", it.name)
                outState.putByteArray("presetBytes", it.bytes)
            }
        }

        private val shaderPicker = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            val pending = descriptor
            descriptor = null
            if (uri == null) {
                sourceUris.clear()
                return@registerForActivityResult
            }
            val app = requireContext().applicationContext
            lifecycleScope.launch {
                val message = try {
                    val resolver = app.contentResolver
                    val filename = pending?.name ?: withContext(Dispatchers.IO) {
                        ExternalShader.documentName(resolver, uri)
                    }
                    val name = if (pending == null && filename.endsWith(".zip", true)) {
                        withContext(Dispatchers.IO) {
                            checkNotNull(resolver.openInputStream(uri)).use {
                                ExternalShader.importZip(rootDir, app.cacheDir, it)
                            }
                        }
                    } else {
                        val input = pending ?: withContext(Dispatchers.IO) {
                            ExternalShader.document(resolver, uri, false, filename)
                        }
                        if (pending != null) sourceUris.add(uri.toString())
                        if (input.name.endsWith(".glslp", true)) {
                            val paths = LibretroPreset.parse(input.bytes).passes.map { it.source }.distinct()
                            if (sourceUris.size < paths.size) {
                                AlertDialog.Builder(requireContext()).setOnKeyListener(DialogMenuKeys())
                                    .setTitle("Shader source ${sourceUris.size + 1} of ${paths.size}")
                                    .setMessage("Choose ${paths[sourceUris.size]} from the extracted pack.")
                                    .setNegativeButton("Cancel", null)
                                    .setPositiveButton("Choose") { _, _ ->
                                        descriptor = input
                                        pickShader()
                                    }.show()
                                return@launch
                            }
                        }
                        val selected = sourceUris.toList()
                        sourceUris.clear()
                        withContext(Dispatchers.IO) {
                            val sources = selected.map {
                                ExternalShader.document(app.contentResolver, android.net.Uri.parse(it), true)
                            }
                            ExternalShader.install(rootDir, input.name, input.bytes, sources)
                        }
                    }
                    refreshShaders()
                    if (name.endsWith(".zip")) {
                        "Imported ${name.removeSuffix(".zip")}. Choose both matching entries for the game and restart."
                    } else if (ExternalShader.isPack(name)) {
                        "Pack imported. Select for the matching game, then restart it."
                    } else {
                        "Imported. Select the shader for a game to test on this GPU."
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    sourceUris.clear()
                    if (isAdded) AlertDialog.Builder(requireContext()).setOnKeyListener(DialogMenuKeys())
                        .setTitle("Shader import failed")
                        .setMessage(e.message ?: "Check the selected files and try again.")
                        .setPositiveButton(android.R.string.ok, null).show()
                    return@launch
                }
                Toast.makeText(app, message, Toast.LENGTH_LONG).show()
            }
        }

        private fun pickShader(): Unit = shaderPicker.launch(arrayOf("*/*"))

        private var shaderRefresh: kotlinx.coroutines.Job? = null

        private fun refreshShaders() {
            val group = requireNotNull(findPreference<PreferenceCategory>("shader_options"))
            val id = gameId
            val assets = requireContext().assets
            shaderRefresh?.cancel()
            shaderRefresh = lifecycleScope.launch {
                val files = withContext(Dispatchers.IO) { runCatching { ExternalShader.files(rootDir) } }
                if (!isAdded) return@launch
                if (id.isNotEmpty()) {
                    val available = withContext(Dispatchers.IO) {
                        runCatching { ExternalShader.essentials(assets) + ExternalShader.files(rootDir, id).map { it.name } }
                    }
                    val names = available.getOrDefault(emptyList())
                    val settings = runCatching { readSettings() }.getOrNull()
                    bindChoice("display_shader", names.filterNot(ExternalShader::isPack), settings)
                    val supportsPacks = settings?.isNull("effective_gpu_driver") == false
                    requireNotNull(findPreference<ListPreference>("graphics_pack")).isVisible = supportsPacks
                    requireNotNull(findPreference<Preference>("export_complete")).isVisible = supportsPacks
                    if (supportsPacks) bindChoice("graphics_pack", names.filter(ExternalShader::isPack), settings)
                    updateTuner(settings?.optString("display_shader").orEmpty())
                    updateExport()
                }
                while (group.preferenceCount > 1) group.removePreference(group.getPreference(1))
                if (files.getOrNull().isNullOrEmpty()) {
                    group.addPreference(Preference(requireContext()).apply {
                        title = if (files.isSuccess) "Essentials are available under Display shader. No imports yet." else "Shader directory unavailable"
                        isSelectable = false
                    })
                }
                files.getOrNull()?.forEach { file ->
                    group.addPreference(Preference(requireContext()).apply {
                        title = file.name
                        summary = if (ExternalShader.isPack(file.name)) "Graphics pack · Export or remove…" else "Shader · Export or remove…"
                        isPersistent = false
                        setOnPreferenceClickListener {
                            AlertDialog.Builder(requireContext())
                                .setTitle(file.name)
                                .setMessage("Export a ZIP or remove this copy for all games. Original files are kept.")
                                .setNegativeButton("Cancel", null)
                                .setNeutralButton("Export") { _, _ ->
                                    exporting = file.name
                                    exportPicker.launch("${file.name}.zip")
                                }
                                .setPositiveButton("Remove") { _, _ -> removeShader(file.name) }
                                .showDecision(AlertDialog.BUTTON_NEUTRAL, AlertDialog.BUTTON_POSITIVE)
                            true
                        }
                    })
                }
            }
        }

        private fun removeShader(name: String) {
            lifecycleScope.launch {
                val result = withContext(Dispatchers.IO) {
                    runCatching { ExternalShader.remove(rootDir, name) }
                }
                if (!isAdded) return@launch
                val message = result.fold({ retained ->
                    if (retained.isEmpty()) "Removed $name. Restart to unload an active pack."
                    else "Removed $name. Files retained in $retained."
                }, { "Cannot remove shader: ${it.message}" })
                Toast.makeText(requireContext(), message, Toast.LENGTH_LONG).show()
                refreshShaders()
            }
        }


        private var exporting: String? = null
        private val exportPicker = registerForActivityResult(ActivityResultContracts.CreateDocument("application/zip")) { uri ->
            val name = exporting ?: return@registerForActivityResult
            exporting = null
            if (uri == null) return@registerForActivityResult
            val game = if (name.endsWith(".zip")) gameId else null
            val app = requireContext().applicationContext
            lifecycleScope.launch {
                val result = withContext(Dispatchers.IO) {
                    runCatching {
                        checkNotNull(app.contentResolver.openOutputStream(uri)).use {
                            ExternalShader.export(rootDir, name, app.cacheDir, it, game)
                        }
                    }
                }
                Toast.makeText(app, result.fold({ "Exported $name" }, { "Export failed: ${it.message}" }), Toast.LENGTH_LONG).show()
            }
        }

        private val gameId get() = requireActivity().intent.getStringExtra(GameSettingsActivity.EXTRA_GAME_ID).orEmpty()
        private var parameterJob: kotlinx.coroutines.Job? = null

        override fun onCreatePreferences(savedInstanceState: Bundle?, rootKey: String?) {
            val name = savedInstanceState?.getString("presetName")
            val bytes = savedInstanceState?.getByteArray("presetBytes")
            if (name != null && bytes != null) {
                descriptor = ExternalShader.Document(name, bytes)
                sourceUris.addAll(savedInstanceState.getStringArrayList("sourceUris").orEmpty())
            }
            exporting = savedInstanceState?.getString("export")
            rootDir = LibraryPaths.root(requireContext())
            setPreferencesFromResource(R.xml.preferences_shaders, rootKey)
            requireNotNull(findPreference<PreferenceCategory>("game")).apply {
                isVisible = gameId.isNotEmpty()
                title = requireActivity().intent.getStringExtra(GameSettingsActivity.EXTRA_GAME_NAME) ?: gameId
            }
            requireNotNull(findPreference<Preference>("import_shader")).setOnPreferenceClickListener {
                descriptor = null
                sourceUris.clear()
                pickShader()
                true
            }
            requireNotNull(findPreference<Preference>("save_preset")).setOnPreferenceClickListener {
                nameExport(false)
                true
            }
            requireNotNull(findPreference<Preference>("export_complete")).setOnPreferenceClickListener {
                nameExport(true)
                true
            }
            requireNotNull(findPreference<Preference>("tune")).setOnPreferenceClickListener {
                requireActivity().setResult(android.app.Activity.RESULT_OK)
                requireActivity().finish()
                true
            }
            refreshShaders()
        }

        private fun readSettings() = JSONObject(NativeBridge.readGameSettings(rootDir, gameId)).also {
            check(!it.has("error")) { it.optString("error") }
        }

        private fun bindChoice(key: String, names: List<String>, settings: JSONObject?) {
            val pref = requireNotNull(findPreference<ListPreference>(key))
            val saved = settings?.optString(key)
            pref.entries = (listOf("Off") + names.map {
                if (it.startsWith("@")) "Essentials · " + it.drop(1).removeSuffix(".glslp") else it
            }).toTypedArray()
            pref.entryValues = (listOf("") + names).toTypedArray()
            pref.value = saved?.takeIf { it in names }.orEmpty()
            pref.isEnabled = saved != null && (names.isNotEmpty() || saved.isNotEmpty())
            pref.summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
            pref.setOnPreferenceChangeListener { _, new ->
                val ok = runCatching {
                    val json = readSettings()
                    if (json.optString(key) != new) {
                        json.put(key, new)
                        if (key == "display_shader") json.remove("shader_parameters")
                        check(JSONObject(NativeBridge.writeGameSettings(rootDir, gameId, json.toString())).getBoolean("ok"))
                        check(readSettings().optString(key) == new)
                    }
                }.isSuccess
                if (!ok) Toast.makeText(context, "Could not save selection.", Toast.LENGTH_LONG).show()
                else if (key == "display_shader") updateTuner(new.toString())
                else Toast.makeText(context, "Restart the game to apply pack changes.", Toast.LENGTH_LONG).show()
                if (ok) updateExport(key, new.toString())
                ok
            }
        }

        private fun updateExport(changed: String? = null, value: String = "") {
            fun selection(key: String) = if (key == changed) value else findPreference<ListPreference>(key)?.value.orEmpty()
            requireNotNull(findPreference<Preference>("export_complete")).isEnabled =
                selection("display_shader").endsWith(".glslp", true) && ExternalShader.isPack(selection("graphics_pack"))
        }

        private fun nameExport(complete: Boolean) {
            val input = android.widget.EditText(requireContext()).apply {
                hint = "Name without extension"
                setSingleLine()
            }
            AlertDialog.Builder(requireContext()).setOnKeyListener(DialogMenuKeys())
                .setTitle(if (complete) "Export complete pack" else "Save as preset")
                .setView(input)
                .setNegativeButton("Cancel", null)
                .setPositiveButton("Save") { _, _ ->
                    val stem = input.text.toString().trim()
                    if (complete) {
                        if (!stem.matches(Regex("[A-Za-z0-9 _-]{1,64}"))) {
                            Toast.makeText(requireContext(), "Use 1–64 letters (A–Z), digits, spaces, _ or -.", Toast.LENGTH_LONG).show()
                            return@setPositiveButton
                        }
                        exporting = "$stem.zip"
                        exportPicker.launch("$stem.zip")
                        return@setPositiveButton
                    }
                    val id = gameId
                    lifecycleScope.launch {
                        val result = withContext(Dispatchers.IO) {
                            runCatching {
                                val settings = JSONObject(NativeBridge.readGameSettings(rootDir, id))
                                val values = settings.optJSONObject("shader_parameters") ?: JSONObject()
                                NativeBridge.saveShaderPreset(rootDir, settings.getString("display_shader"), stem, values.toString())
                            }
                        }
                        if (!isAdded) return@launch
                        val message = result.fold({ "Created $it. Game selection unchanged." }, { "Could not save preset: ${it.message}" })
                        Toast.makeText(requireContext(), message, Toast.LENGTH_LONG).show()
                        if (result.isSuccess) refreshShaders()
                    }
                }.show()
        }

        private fun updateTuner(name: String) {
            parameterJob?.cancel()
            val pref = requireNotNull(findPreference<Preference>("tune"))
            val save = requireNotNull(findPreference<Preference>("save_preset"))
            save.isVisible = false
            pref.isVisible = false
            if (!name.endsWith(".glslp", true)) return
            pref.isEnabled = requireActivity().intent.getBooleanExtra(CAN_TUNE, false)
            pref.summary = if (pref.isEnabled) null else "Open Menu → Shaders during normal gameplay."
            val assets = requireContext().assets
            parameterJob = lifecycleScope.launch {
                pref.isVisible = withContext(Dispatchers.IO) {
                    runCatching { ExternalShader.load(rootDir, name, assets = assets).preset?.parameters?.isNotEmpty() == true }.getOrDefault(false)
                }
                save.isVisible = pref.isVisible
            }
        }
    }
}
