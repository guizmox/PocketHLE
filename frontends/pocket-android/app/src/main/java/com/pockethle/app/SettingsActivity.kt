package com.pockethle.app

import android.os.Bundle
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import kotlinx.coroutines.CancellationException
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.widget.Toolbar
import androidx.lifecycle.lifecycleScope
import androidx.preference.CheckBoxPreference
import androidx.preference.ListPreference
import androidx.preference.Preference
import androidx.preference.PreferenceFragmentCompat
import androidx.preference.SeekBarPreference
import androidx.preference.SwitchPreferenceCompat
import org.json.JSONObject
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Global launcher settings (default backend, log verbosity). */
class SettingsActivity : HostKeyActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_settings)
        setSupportActionBar(findViewById<Toolbar>(R.id.toolbar))
        supportActionBar?.setDisplayHomeAsUpEnabled(true)
        if (savedInstanceState == null) {
            supportFragmentManager.beginTransaction()
                .replace(R.id.preferences_container, GlobalPreferencesFragment())
                .commit()
        }
    }

    override fun onSupportNavigateUp(): Boolean {
        if (supportFragmentManager.backStackEntryCount > 0) supportFragmentManager.popBackStack() else finish()
        return true
    }

    class GlobalPreferencesFragment : ScrollingTitlePreferenceFragment() {
        private lateinit var rootDir: String
        private var descriptor: ExternalShader.Document? = null
        private val sourceUris = arrayListOf<String>()

        override fun onSaveInstanceState(outState: Bundle) {
            super.onSaveInstanceState(outState)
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
                    val input = pending ?: withContext(Dispatchers.IO) {
                        ExternalShader.document(app.contentResolver, uri, false)
                    }
                    if (pending != null) sourceUris.add(uri.toString())
                    if (input.name.endsWith(".glslp", true)) {
                        val paths = LibretroPreset.parse(input.bytes).passes.map { it.source }.distinct()
                        if (sourceUris.size < paths.size) {
                            AlertDialog.Builder(requireContext())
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
                    val name = withContext(Dispatchers.IO) {
                        val sources = selected.map {
                            ExternalShader.document(app.contentResolver, android.net.Uri.parse(it), true)
                        }
                        ExternalShader.install(rootDir, input.name, input.bytes, sources)
                    }
                    refreshShaders()
                    if (ExternalShader.isPack(name)) {
                        "Pack imported. Select for the matching game, then restart it."
                    } else {
                        "Imported. Select in Game Options → Shaders to test on this GPU."
                    }
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    sourceUris.clear()
                    if (isAdded) AlertDialog.Builder(requireContext())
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
            if (preferenceScreen.key != "emulator_options") return
            val group = findPreference<androidx.preference.PreferenceCategory>("shader_options") ?: return
            shaderRefresh?.cancel()
            shaderRefresh = lifecycleScope.launch {
                val files = withContext(Dispatchers.IO) { runCatching { ExternalShader.files(rootDir) } }
                if (!isAdded) return@launch
                while (group.preferenceCount > 1) group.removePreference(group.getPreference(1))
                if (files.getOrNull().isNullOrEmpty()) {
                    group.addPreference(Preference(requireContext()).apply {
                        title = if (files.isSuccess) "No shaders installed" else "Shader directory unavailable"
                        isSelectable = false
                    })
                }
                files.getOrNull()?.forEach { file ->
                    group.addPreference(Preference(requireContext()).apply {
                        title = file.name
                        summary = "Remove from the shared shader library…"
                        isPersistent = false
                        setOnPreferenceClickListener {
                            AlertDialog.Builder(requireContext())
                                .setTitle("Remove ${file.name}?")
                                .setMessage("Remove this copy and disable it for all games? The original file will be kept.")
                                .setNegativeButton("Cancel", null)
                                .setPositiveButton("Remove") { _, _ -> removeShader(file.name) }
                                .show()
                            true
                        }
                    })
                }
            }
        }

        private fun removeShader(name: String) {
            lifecycleScope.launch {
                val result = withContext(Dispatchers.IO) {
                    runCatching {
                        val response = JSONObject(NativeBridge.clearDisplayShader(rootDir, name))
                        check(response.optBoolean("ok")) { response.optString("error") }
                        ExternalShader.remove(rootDir, name)
                    }
                }
                if (!isAdded) return@launch
                val message = result.fold({ "Removed $name" }, { "Cannot remove shader: ${it.message}" })
                Toast.makeText(requireContext(), message, Toast.LENGTH_LONG).show()
                refreshShaders()
            }
        }

        private var current: LauncherConfig = LauncherConfig.default()
        private var original: LauncherConfig = current
        override fun onCreatePreferences(savedInstanceState: Bundle?, rootKey: String?) {
            val name = savedInstanceState?.getString("presetName")
            val bytes = savedInstanceState?.getByteArray("presetBytes")
            if (name != null && bytes != null) {
                descriptor = ExternalShader.Document(name, bytes)
                sourceUris.addAll(savedInstanceState.getStringArrayList("sourceUris").orEmpty())
            }
            rootDir = LibraryPaths.root(requireContext())
            current = readConfig() ?: LauncherConfig.default()
            original = current
            preferenceManager.preferenceDataStore = null
            setPreferencesFromResource(R.xml.preferences_global, null)
            val giz = androidx.preference.PreferenceScreen(requireContext(), null).apply {
                key = "gizmondo_options"; title = "Gizmondo options"
            }
            preferenceScreen.addPreference(giz)
            val ppc = androidx.preference.PreferenceScreen(requireContext(), null).apply {
                key = "pocketpc_options"; title = "PocketPC options"
            }
            preferenceScreen.addPreference(ppc)
            fun identityField(screen: androidx.preference.PreferenceScreen, name: String, label: String) {
                screen.addPreference(androidx.preference.EditTextPreference(requireContext()).apply {
                    key = name; title = label; isPersistent = false
                    val preset = name.endsWith("preset_id")
                    val gizmondo = name.startsWith("gizmondo_")
                    val stored = current.toJson().optString(name)
                    text = if (preset) runCatching {
                        require(stored.length % 2 == 0)
                        val bytes = stored.chunked(2).map { it.toInt(16).toByte() }.toByteArray()
                        if (gizmondo) {
                            require(bytes.size % 2 == 0)
                            val words = bytes.toString(Charsets.UTF_16LE)
                            require(!words.contains('\uFFFD'))
                            words.removeSuffix("\u0000").also { require(!it.contains('\u0000')) }
                        } else {
                            require(bytes.all { it.toInt() in 1..127 })
                            bytes.toString(Charsets.US_ASCII)
                        }
                    }.getOrElse { "" } else stored
                    summaryProvider = androidx.preference.EditTextPreference.SimpleSummaryProvider.getInstance()
                    dialogMessage = if (preset) "Device name. Encoded automatically; applies at the next launch." else "Hexadecimal console identifier. Applies at the next launch."
                    setOnPreferenceChangeListener { _, value ->
                        val input = value.toString()
                        val hex = if (preset) {
                            if (input.isEmpty() || input.contains('\u0000') || (!gizmondo && input.any { it.code > 127 })) {
                                android.widget.Toast.makeText(requireContext(), "Enter a device name" + if (gizmondo) "" else " using ASCII characters", android.widget.Toast.LENGTH_LONG).show()
                                return@setOnPreferenceChangeListener false
                            }
                            val bytes = if (gizmondo) (input + "\u0000").toByteArray(Charsets.UTF_16LE) else input.toByteArray(Charsets.US_ASCII)
                            bytes.joinToString("") { "%02X".format(it.toInt() and 255) }
                        } else input.trim()
                        if (hex.isEmpty() || hex.length % 2 != 0 || hex.length > 8192 || !hex.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
                            android.widget.Toast.makeText(requireContext(), "Enter pairs of hexadecimal digits (1–4096 bytes)", android.widget.Toast.LENGTH_LONG).show()
                            false
                        } else {
                            current = current.copy(originalJson = current.toJson().put(name, hex).toString())
                            writeConfig(); true
                        }
                    }
                })
            }
            val touch = androidx.preference.PreferenceCategory(requireContext()).apply { title = "Touch controls" }
            ppc.addPreference(touch)
            touch.addPreference(ListPreference(requireContext()).apply {
                key = "android_pocketpc_touch_layout"; title = "Touch layout"; dialogTitle = "Touch layout"; isPersistent = false
                entries = arrayOf("Classic", "Controller"); entryValues = arrayOf("classic", "controller")
                value = current.pocketpcTouchLayout
                summaryProvider = Preference.SummaryProvider<ListPreference> { preference ->
                    "${preference.entry ?: "Classic"}\nController aligns P1–P4 and the D-pad/action diamond, with a separate stylus stick. Works with Normal and Big sizes in Display and controls. Applies next launch."
                }
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(pocketpcTouchLayout = value.toString()); writeConfig(); true
                }
            })
            val pocketpc=androidx.preference.PreferenceCategory(requireContext()).apply { title="Global device profile (all PocketPC games)" }
            ppc.addPreference(pocketpc)
            pocketpc.addPreference(ListPreference(requireContext()).apply {
                key="pocketpc_processor"; title="Processor profile"; isPersistent=false
                entries=arrayOf("Intel PXA270 (Dell Axim X51v)","Intel PXA255","StrongARM SA-1110","Generic ARM")
                entryValues=arrayOf("pxa270","pxa255","sa1110","arm")
                value=current.toJson().optString("pocketpc_processor","pxa270")
                // AlertDialog displays its message instead of the single-choice
                // list when both are supplied. Keep help on the settings row.
                dialogTitle="Processor profile"
                summaryProvider=Preference.SummaryProvider<ListPreference> { preference ->
                    "${preference.entry ?: "Intel PXA270 (Dell Axim X51v)"}\nIdentity reported to ARM PocketPC games. Applies next launch without changing CPU speed or backend. MIPS games retain MIPS identity."
                }
                setOnPreferenceChangeListener { _,v ->
                    current=current.copy(originalJson=current.toJson().put("pocketpc_processor",v.toString()).toString())
                    writeConfig();true
                }
            })
            pocketpc.addPreference(ListPreference(requireContext()).apply {
                key = "pocketpc_tilt_input"
                title = "Tilt input (accelerometer)"
                isPersistent = false
                entries = TiltInput.values().map { it.label }.toTypedArray()
                entryValues = TiltInput.values().map { it.id }.toTypedArray()
                value = current.pocketpcTiltInput.id
                summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
                setOnPreferenceChangeListener { _, value ->
                    val input = TiltInput.fromId(value.toString()) ?: return@setOnPreferenceChangeListener false
                    current = current.copy(pocketpcTiltInput = input)
                    writeConfig()
                    true
                }
            })
            if (SHOW_GLOBAL_DEVICE_IDENTITY) {
                identityField(ppc, "device_preset_id", "Device name (Preset ID — WinCE)")
                identityField(ppc, "device_platform_id", "Console identifier (Platform ID — hexadecimal, WinCE)")
                identityField(giz, "gizmondo_preset_id", "Device name (Preset ID — Gizmondo)")
                identityField(giz, "gizmondo_platform_id", "Console identifier (Platform ID — hexadecimal, Gizmondo)")
            }
            fun toggle(keyName: String, label: String, checked: Boolean, update: (Boolean) -> Unit) {
                giz.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                    key = keyName; title = label; isPersistent = false; isChecked = checked
                    setOnPreferenceChangeListener { _, value -> update(value as Boolean); writeConfig(); true }
                })
            }
            toggle("gprs_enabled", "GPRS/data", current.gprsEnabled) { current = current.copy(gprsEnabled = it) }
            giz.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "telephony_enabled"
                title = "Telephony (PAL1)"
                summary = "Use host SIM and radio status. SMS sends require confirmation."
                isPersistent = false
                isChecked = current.telephonyEnabled
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(telephonyEnabled = value as Boolean)
                    writeConfig()
                    true
                }
            })
            val display = findPreference<androidx.preference.PreferenceScreen>("display_options")!!
            giz.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "bluetooth_enabled"
                title = "Bluetooth hardware (Classic / RFCOMM)"
                summary = "Use the device radio for Gizmondo Bluetooth games"
                isPersistent = false
                isChecked = current.bluetoothEnabled
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(bluetoothEnabled = value as Boolean)
                    writeConfig()
                    true
                }
            })
            giz.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "camera_enabled"
                title = "Camera hardware (CAM1)"
                summary = "Allow games to use the rear camera (next launch)"
                isPersistent = false
                isChecked = current.cameraEnabled
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(cameraEnabled = value as Boolean)
                    writeConfig()
                    true
                }
            })
            giz.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "gps_enabled"
                title = "GPS / device location (GPS1)"
                summary = "Allow games to read real device location. Colors Fake GPS is selected at launch."
                isPersistent = false
                isChecked = current.gpsEnabled
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(gpsEnabled = value as Boolean)
                    writeConfig(); true
                }
            })
            val input = androidx.preference.PreferenceScreen(requireContext(), null).apply { key="input_options";title="Controls" }
            preferenceScreen.addPreference(input)
            fun directionalSize(gizmondo: Boolean) {
                val name = if (gizmondo) "Gizmondo arrows and action buttons size" else "PocketPC arrows and stick size"
                display.addPreference(ListPreference(requireContext()).apply {
                    key = if (gizmondo) "android_gizmondo_controls_size" else "android_pocketpc_controls_size"
                    title = name; dialogTitle = name; isPersistent = false
                    entries = arrayOf("Normal", "Big"); entryValues = arrayOf("normal", "big")
                    value = if (gizmondo) current.gizmondoControlsSize else current.pocketpcControlsSize
                    summaryProvider = Preference.SummaryProvider<ListPreference> { pref ->
                        "${pref.entry ?: "Normal"}\nGlobal setting. Big enlarges ${if (gizmondo) "arrows and action buttons" else "directional controls"} by about one third, limited by available space. The game keeps its aspect ratio; its display scale may decrease. Applies next launch."
                    }
                    setOnPreferenceChangeListener { _, value ->
                        current = if (gizmondo) current.copy(gizmondoControlsSize = value.toString())
                            else current.copy(pocketpcControlsSize = value.toString())
                        writeConfig(); true
                    }
                })
            }
            directionalSize(false); directionalSize(true)
            giz.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "android_gizmondo_maximize_screen"
                title = "Maximize screen size by allowing controls to overflow it"
                summary = "Use the whole available screen for the game, with translucent controls over it. Keeps the game aspect ratio and selected scale. Applies next launch."
                isPersistent = false; isChecked = current.gizmondoMaximizeScreen
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(gizmondoMaximizeScreen = value as Boolean)
                    writeConfig(); true
                }
            })
            input.addPreference(Preference(requireContext()).apply {
                key = "input_bindings"
                title = "Input"
                summary = "Keyboard and external controller assignments."
                setOnPreferenceClickListener {
                    startActivity(android.content.Intent(requireContext(), InputSettingsActivity::class.java))
                    true
                }
            })
            findPreference<Preference>("import_shader")!!.setOnPreferenceClickListener {
                descriptor = null
                sourceUris.clear()
                pickShader()
                true
            }
            findPreference<androidx.preference.PreferenceCategory>("graphics_options")!!.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key="gpu_renderer"; title="GPU rendering"; isPersistent=false; isChecked=current.gpuRenderer
                summary="Host OpenGL for OpenGL ES 1.x. Takes effect the next time a game launches."
                setOnPreferenceChangeListener { _, v ->
                    current = current.copy(gpuRenderer = v as Boolean)
                    writeConfig()
                    true
                }
            })
            findPreference<androidx.preference.PreferenceCategory>("graphics_options")!!.addPreference(ListPreference(requireContext()).apply {
                key = "gles_internal_resolution"
                title = "OpenGL ES internal resolution (host OpenGL)"
                isPersistent = false
                entries = arrayOf("Native", "2×", "3×", "4×")
                entryValues = arrayOf("1", "2", "3", "4")
                value = current.glesResolutionScale.toString()
                summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
                setOnPreferenceChangeListener { _, v ->
                    current = current.withGlesResolution(v.toString().toInt(), current.glesResolutionAllSizes)
                    findPreference<CheckBoxPreference>("gles_resolution_all_sizes")?.apply {
                        isChecked = current.glesResolutionAllSizes
                        isEnabled = current.glesResolutionScale > 1
                    }
                    writeConfig()
                    true
                }
            })
            findPreference<androidx.preference.PreferenceCategory>("graphics_options")!!.addPreference(CheckBoxPreference(requireContext()).apply {
                key = "gles_resolution_all_sizes"
                title = "Apply to all resolutions, including sizes other than 320×240"
                summary = "When unchecked, only 320×240 and 240×320 are scaled. Applies the next time a game launches."
                isPersistent = false
                isChecked = current.glesResolutionAllSizes
                isEnabled = current.glesResolutionScale > 1
                setOnPreferenceChangeListener { _, v ->
                    current = current.withGlesResolution(current.glesResolutionScale, v as Boolean)
                    writeConfig()
                    true
                }
            })
            findPreference<androidx.preference.PreferenceCategory>("graphics_options")!!.addPreference(
                SeekBarPreference(requireContext()).apply {
                    key = "frame_rate_limit"
                    bindFrameRate(current.frameRateLimit) { selected ->
                        current = current.copy(frameRateLimit = selected)
                        writeConfig()
                        current.frameRateLimit == selected
                    }
                }
            )

            findPreference<SwitchPreferenceCompat>("experimental_vfp")?.apply {
                isChecked = current.experimentalVfp
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(experimentalVfp = value as Boolean)
                    writeConfig()
                    true
                }
            }
            findPreference<androidx.preference.PreferenceCategory>("misc_options")!!.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "show_fps"; title = "Show FPS on game screen"; isPersistent = false; isChecked = current.showFps
                summary = "Shows a small counter of rendered frames on the game screen. Applies on the next launch."
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(showFps = value as Boolean)
                    writeConfig()
                    true
                }
            })
            findPreference<androidx.preference.PreferenceCategory>("misc_options")!!.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "show_ips"; title = "Show IPS on game screen"; isPersistent = false; isChecked = current.showIps
                summary = "Shows changed images per second at the top right. Applies on next launch. Uses CPU pixel readback for OpenGL ES."
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(showIps = value as Boolean)
                    writeConfig()
                    true
                }
            })
            findPreference<androidx.preference.PreferenceCategory>("misc_options")!!.addPreference(SwitchPreferenceCompat(requireContext()).apply {
                key = "show_cpu_gpu"; title = "Show CPU/GPU/RAM usage"; isPersistent = false; isChecked = current.showCpuGpu
                summary = "Shows PocketHLE CPU and resident RAM usage plus system GPU load at the top left. GPU shows N/A when unavailable. Applies on next launch."
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(showCpuGpu = value as Boolean)
                    writeConfig()
                    true
                }
            })
            findPreference<SeekBarPreference>("verbosity")?.apply {
                value = current.verbosity
                setOnPreferenceChangeListener { _, newValue ->
                    current = current.copy(verbosity = (newValue as Int))
                    writeConfig()
                    true
                }
            }
            // Stored as a 0..1 float in `config.json` (the desktop
            // launcher reads the same field), shown here as a percentage
            // because a SeekBarPreference only deals in ints.
            findPreference<SeekBarPreference>("controls_opacity")?.apply {
                value = (current.controlsOpacity * 100f).toInt().coerceIn(10, 100)
                setOnPreferenceChangeListener { _, newValue ->
                    val percent = (newValue as Int).coerceIn(10, 100)
                    current = current.copy(controlsOpacity = percent / 100f)
                    writeConfig()
                    true
                }
            }
            findPreference<Preference>("library_root")?.summary = rootDir
            findPreference<Preference>("cleanup_cab")?.setOnPreferenceClickListener { preference ->
                preference.isEnabled = false
                lifecycleScope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching { JSONObject(NativeBridge.cleanupCabInstallFiles(rootDir)) }
                    }
                    preference.isEnabled = true
                    val response = result.getOrNull()
                    if (isAdded) {
                        val ok = response?.optBoolean("ok") == true
                        AlertDialog.Builder(requireContext())
                            .setTitle(if (ok) "CAB cleanup complete" else "CAB cleanup failed")
                            .setMessage(
                                response?.optString(if (ok) "message" else "error")
                                    ?: result.exceptionOrNull()?.localizedMessage
                                    ?: "Could not check CAB install files."
                            )
                            .setPositiveButton(android.R.string.ok, null)
                            .show()
                    }
                }
                true
            }
            if (rootKey != null) preferenceScreen = findPreference<androidx.preference.PreferenceScreen>(rootKey)!!
        }

        override fun onResume() {
            super.onResume()
            refreshShaders()
            // Reload independently saved visual bindings before any later preference write.
            readConfig()?.let {
                current = it
                original = it
            }
        }

        override fun onPreferenceTreeClick(preference: Preference): Boolean {
            if (preference is androidx.preference.PreferenceScreen) {
                parentFragmentManager.beginTransaction()
                    .replace(R.id.preferences_container, GlobalPreferencesFragment().apply { arguments = Bundle().apply { putString(PreferenceFragmentCompat.ARG_PREFERENCE_ROOT, preference.key) } })
                    .addToBackStack(null).commit()
                return true
            }
            return super.onPreferenceTreeClick(preference)
        }

        private fun readConfig(): LauncherConfig? {
            val raw = NativeBridge.readConfig(rootDir)
            return runCatching {
                val obj = JSONObject(raw)
                if (obj.has("ok") && !obj.optBoolean("ok", true)) null
                else LauncherConfig.fromJson(obj)
            }.getOrNull()
        }

        private fun writeConfig() {
            val result = runCatching {
                JSONObject(NativeBridge.writeConfigChanges(rootDir, original.toJson().toString(), current.toJson().toString()))
            }.getOrNull()
            if (result?.optBoolean("ok", false) != true) {
                android.widget.Toast.makeText(context, result?.optString("error") ?: "Could not save settings", android.widget.Toast.LENGTH_LONG).show()
                current = readConfig() ?: original
                original = current
                return
            }
            val saved = runCatching { JSONObject(NativeBridge.readConfig(rootDir)) }.getOrNull()
            if (result?.optBoolean("ok", false) == true && saved?.optString("android_pocketpc_touch_layout", "") != current.pocketpcTouchLayout) {
                android.widget.Toast.makeText(context, "Touch layout could not be saved. Please update PocketHLE-Reborn and try again.", android.widget.Toast.LENGTH_LONG).show()
            }
            if (result?.optBoolean("ok", false) == true &&
                (saved == null || !saved.has("android_gizmondo_maximize_screen") ||
                    saved.optBoolean("android_gizmondo_maximize_screen") != current.gizmondoMaximizeScreen)) {
                android.widget.Toast.makeText(context, "Screen size setting was not saved. Rebuild the native libraries and APK together.", android.widget.Toast.LENGTH_LONG).show()
            }
            val gpuSaved = saved != null && saved.optString("frame_rate_limit", "") == current.frameRateLimit && saved.has("gpu_renderer") && saved.optBoolean("gpu_renderer") == current.gpuRenderer && saved.has("gles_internal_resolution") && saved.optInt("gles_internal_resolution") == current.glesInternalResolution
            if (result?.optBoolean("ok", false) == true && saved?.optString("android_gizmondo_controls_size", "") != current.gizmondoControlsSize) {
                android.widget.Toast.makeText(context, "Control size could not be saved. Please update PocketHLE-Reborn and try again.", android.widget.Toast.LENGTH_LONG).show()
            }
            if (result?.optBoolean("ok", false) == true && saved?.optString("android_pocketpc_controls_size", "") != current.pocketpcControlsSize) {
                android.widget.Toast.makeText(context, "Control size was not saved. Rebuild and install the updated native libraries and APK.", android.widget.Toast.LENGTH_LONG).show()
            }
            if (!gpuSaved) android.widget.Toast.makeText(context, "GPU setting was not saved. Rebuild and install the updated native libraries and APK.", android.widget.Toast.LENGTH_LONG).show()
            current = saved?.let { runCatching { LauncherConfig.fromJson(it) }.getOrNull() } ?: current
            original = current
        }
    }
}

private const val SHOW_GLOBAL_DEVICE_IDENTITY = false

// Keep the stored strings shared with the native launcher. Save once on release.
internal fun SeekBarPreference.bindFrameRate(
    selected: String,
    global: String? = null,
    save: (String) -> Boolean
) {
    val limits = listOf("10", "15", "20", "30", "45", "60", "120", "unlimited")
    val steps = if (global == null) limits else listOf("inherit") + limits
    fun label(limit: String) = if (limit == "unlimited") "Unlimited" else "$limit fps"
    fun display(step: String): String {
        val inherited = global?.takeIf { it in limits } ?: "60"
        return if (step == "inherit") "Emulator default (${label(inherited)})" else label(step)
    }
    isPersistent = false
    min = 0
    max = steps.lastIndex
    seekBarIncrement = 1
    isAdjustable = true
    value = steps.indexOf(selected).takeIf { it >= 0 } ?: steps.indexOf("60")
    title = "Frame rate limit"
    val help = if (global == null) {
        "Default maximum game FPS. Games can inherit this limit or choose another value, including Unlimited. Applies next launch."
    } else {
        "Maximum game FPS, or Unlimited. Emulator default inherits the global limit. Restart the game to apply."
    }
    summary = display(steps[value]) + "\n" + help
    setOnPreferenceChangeListener { _, newValue ->
        val step = steps[newValue as Int]
        val saved = save(step)
        if (saved) summary = display(step) + "\n" + help
        saved
    }
}
