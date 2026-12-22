package com.pockethle.app

import android.os.Bundle
import androidx.appcompat.widget.Toolbar
import androidx.preference.ListPreference
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

/** Per-game settings sheet. */
class GameSettingsActivity : HostKeyActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_settings)
        setSupportActionBar(findViewById<Toolbar>(R.id.toolbar))
        supportActionBar?.setDisplayHomeAsUpEnabled(true)
        title = intent.getStringExtra(EXTRA_GAME_NAME)
            ?: getString(R.string.game_settings_title)
        if (savedInstanceState == null) {
            supportFragmentManager.beginTransaction()
                .replace(
                    R.id.preferences_container,
                    GamePreferencesFragment().apply {
                        arguments = Bundle().apply {
                            putString(
                                EXTRA_GAME_ID,
                                intent.getStringExtra(EXTRA_GAME_ID),
                            )
                        }
                    },
                )
                .commit()
        }
    }

    override fun onSupportNavigateUp(): Boolean {
        finish()
        return true
    }

    class GamePreferencesFragment : ScrollingTitlePreferenceFragment() {
        private lateinit var rootDir: String
        private lateinit var gameId: String
        private var supportLibraries = emptyList<String>()
        private var current: GameSettings = GameSettings.default()

        override fun onCreatePreferences(savedInstanceState: Bundle?, rootKey: String?) {
            rootDir = LibraryPaths.root(requireContext())
            gameId = arguments?.getString(EXTRA_GAME_ID).orEmpty()
            current = readGameSettings() ?: GameSettings.default()
            val isGizmondo = NativeBridge.isGizmondoGame(rootDir, gameId)
            val display = if (isGizmondo || current.windowsCe != null) null else runCatching {
                JSONObject(NativeBridge.displayChoices(rootDir, gameId))
            }.getOrNull()
            val graphics = display?.optJSONObject("graphics")
            val showGles = !isGizmondo && (current.windowsCe != null || graphics?.optBoolean("gles") == true)
            setPreferencesFromResource(R.xml.preferences_game, rootKey)
            findPreference<ListPreference>("display_shader")?.apply {
                isEnabled = false
                lifecycleScope.launch {
                    val files = withContext(Dispatchers.IO) { runCatching { ExternalShader.files(rootDir, gameId) } }
                    val names = files.getOrElse {
                        summary = "Shader directory unavailable"
                        return@launch
                    }.map { it.name }
                    entries = (listOf("Off") + names).toTypedArray()
                    entryValues = (listOf("") + names).toTypedArray()
                    value = current.displayShader.takeIf { it in names }.orEmpty()
                    if (!value.isNullOrEmpty()) refreshParameters()
                    if (names.isEmpty()) {
                        summary = "Off · Import files in Emulator Options → Shaders."
                    } else {
                        summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
                        isEnabled = true
                    }
                }
                setOnPreferenceChangeListener { _, newValue ->
                    val previous = current
                    if (newValue == previous.displayShader) return@setOnPreferenceChangeListener true
                    current = current.copy(displayShader = newValue.toString(), shaderParameters = emptyMap())
                    val saved = writeGameSettings()
                    if (!saved) {
                        current = previous
                    } else {
                        refreshParameters()
                        if (ExternalShader.isPack(previous.displayShader) &&
                            requireActivity().intent.getBooleanExtra(EXTRA_IN_SESSION, false)
                        ) {
                            android.widget.Toast.makeText(context, "Restart the game to remove the previous pack.", android.widget.Toast.LENGTH_LONG).show()
                        }
                    }
                    saved
                }
            }
            findPreference<ListPreference>("upscale_filter")?.apply {
                val filters = PresentationFilters.ids
                entries = filters.map(PresentationFilters::label).toTypedArray()
                entryValues = filters.toTypedArray()
                value = current.upscaleFilter
                summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
                setOnPreferenceChangeListener { _, newValue ->
                    val previous = current
                    current = current.copy(upscaleFilter = newValue.toString())
                    val saved = writeGameSettings()
                    if (!saved) current = previous
                    saved
                }
            }
            if (current.windowsCe != null) {
                val json = JSONArray(NativeBridge.windowsCeProfiles())
                val profiles = List(json.length()) { json.getJSONObject(it) }
                preferenceScreen.addPreference(ListPreference(requireContext()).apply {
                    key = "windows_ce_profile"
                    title = "Windows CE profile"
                    entries = profiles.map { it.getString("label") }.toTypedArray()
                    entryValues = profiles.map { it.getString("value") }.toTypedArray()
                    isPersistent = false
                    order = -1
                    value = current.windowsCe
                    summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
                    setOnPreferenceChangeListener { _, selected ->
                        current = current.copy(windowsCe = selected.toString())
                        writeGameSettings()
                        true
                    }
                })
            }
            findPreference<androidx.preference.SwitchPreferenceCompat>("gizmondo_rotation")?.apply {
                isVisible = isGizmondo
                isChecked = current.screen == "qvga"
                setOnPreferenceChangeListener { _, value ->
                    val previous = current
                    current = current.copy(screen = if (value == true) "qvga" else "portrait", rotation = "none")
                    val saved = writeGameSettings()
                    if (!saved) current = previous
                    saved
                }
            }
            findPreference<ListPreference>("screen")?.isVisible =
                !isGizmondo
            findPreference<androidx.preference.PreferenceCategory>("device_identity_category")?.isVisible =
                !isGizmondo
            findPreference<ListPreference>("gpu_compatibility_profile")?.apply {
                isVisible = showGles
                entries = arrayOf("Generic OpenGL ES (1.1, Common)", "NVIDIA GoForce 5500 (OpenGL ES 1.1, Common)", "Intel 2700G (OpenGL ES 1.0, Common-Lite)", "Generic OpenGL ES (2.0, Common)")
                entryValues = arrayOf("generic", "nvidia_goforce5500", "intel2700g", "adreno200")
                value = current.gpuCompatibilityProfile
                summaryProvider = androidx.preference.Preference.SummaryProvider<ListPreference> { "${it.entry}\nChoose the GPU targeted by this game. Generic OpenGL ES 2.0 uses the host GPU for OpenGL ES 2.0." }
                setOnPreferenceChangeListener { _, newValue ->
                    current = current.copy(gpuCompatibilityProfile = newValue.toString())
                    writeGameSettings(); true
                }
            }
            if (!isGizmondo) {
                val controlsCategory = findPreference<androidx.preference.PreferenceCategory>("controls_category")!!
                val identityCategory = findPreference<androidx.preference.PreferenceCategory>("device_identity_category")!!
                val editor=androidx.preference.Preference(requireContext()).apply {
                    key="ppc_stylus_editor";isPersistent=false
                    setOnPreferenceClickListener {
                        if (current.controlsMode() == "grid") {
                            val dialog = AddDataDialog(requireContext()) { false }
                            dialog.setTitle("Configure Grid")
                            dialog.setMessage("L1 + R1 cycles grid sizes. L2 + R2 toggles editing. L3 + R3 clears the selected assignment. You can also use the controls below the game screen.")
                            dialog.setButton(android.content.DialogInterface.BUTTON_POSITIVE, "Start the game and configure the touch grid") { _, _ ->
                                startActivity(android.content.Intent(requireContext(), GameActivity::class.java)
                                    .putExtra(GameActivity.EXTRA_GAME_ID, gameId)
                                    .putExtra(GameActivity.EXTRA_CONFIGURE_GRID, true))
                                requireActivity().finish()
                            }
                            dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ -> }
                            dialog.show()
                            dialog.getButton(android.content.DialogInterface.BUTTON_POSITIVE).requestFocus()
                        } else {
                            val config = LauncherConfig.fromJson(JSONObject(NativeBridge.readConfig(rootDir)))
                            StylusControlsDialog(requireContext(), current, config).show()
                        }
                        true
                    }
                }
                val viewGrid = androidx.preference.Preference(requireContext()).apply {
                    key = "ppc_view_grid"
                    title = "View Grid"
                    isPersistent = false
                    setOnPreferenceClickListener {
                        val config = LauncherConfig.fromJson(JSONObject(NativeBridge.readConfig(rootDir)))
                        StylusControlsDialog(requireContext(), current, config, viewGrid = true).show()
                        true
                    }
                }
                fun updateEditor() {
                    viewGrid.isVisible = current.controlsMode() == "grid"
                    // The grid editor launches a new emulator instance.
                    editor.isVisible = current.controlsMode() == "zones" ||
                        (viewGrid.isVisible && !requireActivity().intent.getBooleanExtra(EXTRA_IN_SESSION, false))
                    updateKeyboardOptions()
                    editor.title=if(current.controlsMode()=="zones") "Test controls…" else "Configure Grid"
                    editor.summary=if(current.controlsMode()=="zones") "Test arrows / D-pad and progressive left-stick movement without starting a game." else "Start the game and configure the touch grid over the live game screen."
                }
                controlsCategory.addPreference(ListPreference(requireContext()).apply {
                    key="pocketpc_controls";title="Control mode";isPersistent=false
                    if (current.windowsCe != null) {
                        entries = arrayOf("Normal", "Direct Keyboard")
                        entryValues = arrayOf("normal", "direct")
                    } else {
                        entries = arrayOf("Normal", "Touch steering", "Touch zone mapping", "Direct Keyboard")
                        entryValues = arrayOf("normal", "zones", "grid", "direct")
                    }
                    value = current.controlsMode()
                    summaryProvider=androidx.preference.Preference.SummaryProvider<ListPreference> { current.controlsDescription() }
                    setOnPreferenceChangeListener {_,v->
                        val previous = current
                        current = current.withControlsMode(v.toString())
                        val saved = writeGameSettings()
                        if (!saved) current = previous
                        updateEditor()
                        saved
                    }
                })
                controlsCategory.addPreference(editor)
                controlsCategory.addPreference(viewGrid)
                updateEditor()
                controlsCategory.addPreference(androidx.preference.SwitchPreferenceCompat(requireContext()).apply {
                    key="pocketpc_phone_softkeys"; title="Smartphone keypad mapping"; isPersistent=false
                    isChecked=current.pocketpcPhoneSoftkeys
                    summary="Classic portrait: F1 / 1 / 3 / F2 above Enter / 7 / 9 / 5. Classic landscape. Left: F1 / 1 above Enter / 7. Right: 3 / F2 above 9 / 5. Controller: F1/1 left, 3/F2 right, 5/7/9/Enter in the diamond, */0/# in the toolbar. Screen, D-pad, stick and slot sizes stay unchanged. Map Tab/Esc/Turbo to F1/F2/5, P1–P4 to 1/3/7/9, A/B/C to */#/0; Action remains Enter. Applies after the action/P swap to keyboard, gamepad and on-screen controls. Grid-bound inputs remain touches; use Normal control mode for phone-game arrows. Restart the game to apply."
                    setOnPreferenceChangeListener { _, value ->
                        current=current.copy(pocketpcPhoneSoftkeys=value as Boolean)
                        writeGameSettings();true
                    }
                })
                controlsCategory.addPreference(androidx.preference.SwitchPreferenceCompat(requireContext()).apply {
                    key="pocketpc_swap_button_groups"; title="Swap action / P buttons"; isPersistent=false
                    isChecked=current.pocketpcSwapButtonGroups
                    summary="Exchange A/B/C/Action with P1–P4 on screen and for keyboard/gamepad inputs. Applies to Classic and Controller layouts, Normal and Big. Restart the game to apply."
                    setOnPreferenceChangeListener { _, value ->
                        current=current.copy(pocketpcSwapButtonGroups=value as Boolean)
                        writeGameSettings();true
                    }
                })
                fun identityField(keyName: String, label: String, initial: String, update: (String) -> Unit) {
                    identityCategory.addPreference(androidx.preference.EditTextPreference(requireContext()).apply {
                        key = keyName; title = label; isPersistent = false; text = initial
                        summaryProvider = androidx.preference.EditTextPreference.SimpleSummaryProvider.getInstance()
                        dialogMessage = "Empty = device default. Applies at the next launch." + if ((keyName.endsWith("device_id") || keyName.endsWith("preset_id"))) " Enter hexadecimal byte pairs." else ""
                        if (keyName == "pocketpc_random_seed") {
                            dialogMessage = "Compatibility setting, not hardware identity. Use to reproduce a legacy registration request. Decimal 0–4294967295; empty = normal randomness. Overrides every srand seed for this game."
                            setOnBindEditTextListener { it.inputType = android.text.InputType.TYPE_CLASS_NUMBER }
                        }
                        setOnPreferenceChangeListener { _, value ->
                            val input = value.toString()
                            val valid = !input.contains('\u0000') && when (keyName) {
                                "pocketpc_random_seed" -> input.isEmpty() || (input.all { it in '0'..'9' } && input.toLongOrNull()?.let { it in 0L..4294967295L } == true)
                                "pocketpc_oem_info", "pocketpc_platform_type", "pocketpc_owner_name" -> input.length <= 255
                                "pocketpc_device_name" -> input.length <= 4096 && input.all { it.code <= 127 }
                                else -> input.length <= 8192 && input.length % 2 == 0 && input.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }
                            }
                            if (!valid) {android.widget.Toast.makeText(requireContext(), "Invalid identity value", android.widget.Toast.LENGTH_LONG).show();false}
                            else {update(input);writeGameSettings();true}
                        }
                    })
                }
                identityCategory.addPreference(ListPreference(requireContext()).apply {
                    isVisible = current.windowsCe == null
                    order = 0
                    key = "pocketpc_version"
                    title = "Windows CE version"
                    isPersistent = false
                    val versions = arrayOf("2.11", "3.0", "4.0", "4.2", "5.0", "5.1", "5.2", "6.0")
                    entries = arrayOf("Default (5.2)", *versions)
                    entryValues = arrayOf("default", *versions)
                    value = current.pocketpcVersion ?: "default"
                    summaryProvider = androidx.preference.Preference.SummaryProvider<ListPreference> {
                        "${it.entry} · Reported to this application at the next launch."
                    }
                    setOnPreferenceChangeListener { _, selected ->
                        val previous = current
                        current = current.copy(pocketpcVersion = selected.toString().takeUnless { it == "default" })
                        val saved = writeGameSettings()
                        if (!saved) current = previous
                        saved
                    }
                })
                identityField("pocketpc_oem_info", "OEM model (readable text)", current.pocketpcOemInfo) {current=current.copy(pocketpcOemInfo=it)}
                identityField("pocketpc_platform_type", "Platform type (readable text)", current.pocketpcPlatformType) {current=current.copy(pocketpcPlatformType=it)}
                findPreference<androidx.preference.PreferenceCategory>("graphics_category")!!.addPreference(ListPreference(requireContext()).apply {
                    isVisible = current.windowsCe != null || graphics?.optBoolean("gapi") == true
                    key="pocketpc_gapi_columns";title="GAPI display compatibility";isPersistent=false
                    entries=arrayOf("Linear scanlines (default)","Rotated LCD columns")
                    entryValues=arrayOf("false","true");value=current.pocketpcGapiColumns.toString()
                    summaryProvider=androidx.preference.Preference.SummaryProvider<ListPreference> { "${it.entry}\nUse Rotated LCD columns if the image or text wraps around the screen or appears shifted. Restart the game to apply." }
                    // AlertDialog's message hides its single-choice list.
                    // The settings-row summary already contains the help text.
                    dialogTitle="GAPI display compatibility"
                    setOnPreferenceChangeListener { _, value ->
                        current=current.copy(pocketpcGapiColumns=value.toString()=="true");writeGameSettings();true
                    }
                })
                identityField("pocketpc_random_seed", "Random seed override (compatibility)", current.pocketpcRandomSeed) {current=current.copy(pocketpcRandomSeed=it)}
                identityField("pocketpc_owner_name", "Owner name (PocketPC)", current.pocketpcOwnerName) {current=current.copy(pocketpcOwnerName=it)}
                identityField("pocketpc_device_name", "Device name (Preset ID — ASCII)", current.pocketpcDeviceName) {current=current.copy(pocketpcDeviceName=it)}
                identityField("pocketpc_preset_id", "Preset ID override (hexadecimal)", current.pocketpcPresetId) {current=current.copy(pocketpcPresetId=it)}
                identityField("pocketpc_device_id", "PocketPC ID (Platform ID — hexadecimal)", current.pocketpcDeviceId) {current=current.copy(pocketpcDeviceId=it)}
            }
            findPreference<androidx.preference.PreferenceCategory>("graphics_category")!!
                .addPreference(ListPreference(requireContext()).apply {
                    isVisible = showGles
                    key = "egl_surface_format"
                    title = "OpenGL ES surface format"
                    isPersistent = false
                    entries = arrayOf("Auto", "RGB565 only", "RGBA8888 only")
                    entryValues = arrayOf("auto", "rgb565_only", "rgba8888_only")
                    value = current.eglSurfaceFormat
                    dialogTitle = title
                    summaryProvider = androidx.preference.Preference.SummaryProvider<ListPreference> {
                        "${it.entry}\nControls the formats offered to OpenGL ES 1.x games. Restart the game to apply."
                    }
                    setOnPreferenceChangeListener { _, value ->
                        current = current.copy(eglSurfaceFormat = value.toString())
                        writeGameSettings()
                        true
                    }
                })
            val controlsCategory = findPreference<androidx.preference.PreferenceCategory>("controls_category")!!
            val tiltPreference = ListPreference(requireContext()).apply {
                key = "pocketpc_tilt_input"
                title = "Tilt input (accelerometer)"
                isPersistent = false
                entries = if (isGizmondo) arrayOf(TiltInput.ACCELEROMETER.label) else arrayOf("Emulator Default") + TiltInput.values().map { it.label }
                entryValues = if (isGizmondo) arrayOf(TiltInput.ACCELEROMETER.id) else arrayOf("inherit") + TiltInput.values().map { it.id }
                value = if (isGizmondo) TiltInput.ACCELEROMETER.id else current.pocketpcTiltInput?.id ?: "inherit"
                summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
                isEnabled = current.accelerometerArrows == "disabled"
                setOnPreferenceChangeListener { _, value ->
                    current = current.copy(pocketpcTiltInput = TiltInput.fromId(value.toString()))
                    writeGameSettings(); true
                }
            }
            controlsCategory.addPreference(tiltPreference)
            val outputPreference = ListPreference(requireContext()).apply {
                key = "accelerometer_output"; title = "Accelerometer output"; isPersistent = false
                entries = arrayOf("Arrows", "Stick"); entryValues = arrayOf("arrows", "stick")
                value = current.accelerometerOutput
                isEnabled = current.accelerometerArrows != "disabled"
                summaryProvider = androidx.preference.Preference.SummaryProvider<ListPreference> { "${it.entry}\nStick adjusts aiming through the existing relative-aim controls. It does not activate the visible pointer or touch-grid assignments. Restart the game to apply." }
                setOnPreferenceChangeListener { _, value -> current = current.copy(accelerometerOutput = value.toString()); writeGameSettings(); true }
            }
            val sensitivities = listOf("disabled", "low", "medium", "high")
            val labels = listOf("Disabled", "Low sensitivity", "Medium sensitivity", "High sensitivity")
            controlsCategory.addPreference(androidx.preference.SeekBarPreference(requireContext()).apply {
                key = "accelerometer_arrows"
                title = if (isGizmondo) "Accelerometer → arrows" else "Accelerometer mapping"
                isPersistent = false
                min = 0; max = 3; seekBarIncrement = 1; isAdjustable = true
                value = sensitivities.indexOf(current.accelerometerArrows).coerceAtLeast(0)
                fun updateSummary(index: Int) { summary = "${labels[index]}\nHold the device comfortably when starting or resuming the game to set neutral. Tilt input is disabled while this mode is active. Restart the game to apply." }
                updateSummary(value)
                setOnPreferenceChangeListener { _, newValue ->
                    val index = (newValue as Int).coerceIn(0, 3)
                    current = current.copy(accelerometerArrows = sensitivities[index])
                    tiltPreference.isEnabled = index == 0
                    outputPreference.isEnabled = index != 0
                    updateSummary(index); writeGameSettings(); true
                }
            })
            if (!isGizmondo) controlsCategory.addPreference(outputPreference)
            if (!isGizmondo) configureDisplay(display?.optJSONArray("screens"))
            val globalFrameLimit = runCatching {
                JSONObject(NativeBridge.readConfig(rootDir)).optString("frame_rate_limit", "60")
            }.getOrDefault("60")
            findPreference<androidx.preference.SeekBarPreference>("frame_rate_limit")?.bindFrameRate(
                current.frameRateLimit ?: "inherit", globalFrameLimit
            ) { selected ->
                val previous = current
                current = current.copy(frameRateLimit = selected.takeUnless { it == "inherit" })
                val saved = writeGameSettings()
                if (!saved) current = previous
                saved
            }
            findPreference<ListPreference>("dpad_deadzone")?.apply {
                value = current.dpadDeadzone
                setOnPreferenceChangeListener { _, newValue ->
                    current = current.copy(dpadDeadzone = newValue.toString())
                    writeGameSettings()
                    true
                }
            }
            // Keep programmatically added controls in desktop reading order.
            listOf(
                "dpad_deadzone", "pocketpc_tilt_input", "accelerometer_arrows",
                "accelerometer_output", "pocketpc_phone_softkeys", "pocketpc_swap_button_groups",
                "pocketpc_controls", "ppc_stylus_editor", "ppc_view_grid"
            ).forEachIndexed { index, name ->
                findPreference<androidx.preference.Preference>(name)?.order = index
            }
            if (!isGizmondo) updateKeyboardOptions()
            if (supportLibraries.isNotEmpty()) {
                preferenceScreen.addPreference(androidx.preference.Preference(requireContext()).apply {
                    title = "Support libraries"
                    summary = supportLibraries.joinToString(", ")
                    isPersistent = false
                    isSelectable = false
                })
            }
        }

        private fun configureDisplay(json: JSONArray?) {
            val resolution = findPreference<ListPreference>("screen") ?: return
            val orientation = findPreference<ListPreference>("screen_orientation") ?: return
            orientation.isVisible = false
            resolution.summaryProvider = androidx.preference.Preference.SummaryProvider<ListPreference> {
                "${it.entry}\n${getString(R.string.pref_screen_summary)}"
            }
            fun saveScreen(id: String): Boolean {
                val previous = current
                current = current.copy(screen = id)
                if (writeGameSettings()) return true
                current = previous
                return false
            }
            resolution.value = current.screen
            resolution.setOnPreferenceChangeListener { _, value -> saveScreen(value.toString()) }
            // Windows CE images retain their existing panel selector.
            if (json == null) return
            val screens = runCatching {
                List(json.length()) { json.getJSONObject(it) }
            }.getOrNull() ?: return
            fun selected() = screens.firstOrNull { it.getString("id") == current.screen }
            fun refresh(screen: JSONObject) {
                val landscape = screen.getBoolean("landscape")
                val sizes = screens.filter { it.getBoolean("landscape") == landscape }
                orientation.value = landscape.toString()
                resolution.entries = sizes.map { it.getString("label") }.toTypedArray()
                resolution.entryValues = sizes.map { it.getString("id") }.toTypedArray()
                resolution.value = screen.getString("id")
            }
            val initial = selected() ?: return
            resolution.setTitle(R.string.pref_resolution_title)
            orientation.entries = arrayOf("Portrait", "Landscape")
            orientation.entryValues = arrayOf("false", "true")
            orientation.summaryProvider = ListPreference.SimpleSummaryProvider.getInstance()
            orientation.isVisible = true
            refresh(initial)
            orientation.setOnPreferenceChangeListener { _, value ->
                val old = selected() ?: return@setOnPreferenceChangeListener false
                if (old.getBoolean("landscape").toString() == value) return@setOnPreferenceChangeListener true
                val next = screens.firstOrNull { it.getString("id") == old.getString("rotated") }
                    ?: return@setOnPreferenceChangeListener false
                if (!saveScreen(next.getString("id"))) return@setOnPreferenceChangeListener false
                refresh(next)
                true
            }
        }

        private fun readGameSettings(): GameSettings? {
            if (gameId.isEmpty()) return null
            val raw = NativeBridge.readGameSettings(rootDir, gameId)
            return runCatching {
                val obj = JSONObject(raw)
                if (obj.has("ok") && !obj.optBoolean("ok", true)) null
                else {
                    val libraries = obj.optJSONArray("support_libraries") ?: JSONArray()
                    supportLibraries = List(libraries.length()) { libraries.getString(it) }
                    GameSettings.fromJson(obj)
                }
            }.getOrNull()
        }

        private fun updateKeyboardOptions() {
            val enabled = !current.directKeyboard()
            fun enable(key: String, available: Boolean) {
                findPreference<androidx.preference.Preference>(key)?.isEnabled = available
            }
            enable("pocketpc_swap_button_groups", enabled)
            enable("pocketpc_phone_softkeys", enabled)
            enable("accelerometer_arrows", enabled)
            enable("accelerometer_output", enabled && current.accelerometerArrows != "disabled")
            enable("pocketpc_tilt_input", enabled && current.accelerometerArrows == "disabled")
            enable("dpad_deadzone", enabled || current.windowsCe == null)
        }

        private var parameterJob: kotlinx.coroutines.Job? = null

        private fun saveParameters(values: Map<String, Float>): Boolean {
            val previous = current
            current = current.copy(shaderParameters = values)
            if (writeGameSettings()) return true
            current = previous
            return false
        }

        private fun refreshParameters() {
            parameterJob?.cancel()
            val group = findPreference<androidx.preference.PreferenceCategory>("shaders_category") ?: return
            while (group.preferenceCount > 1) group.removePreference(group.getPreference(1))
            val name = current.displayShader
            if (ExternalShader.isPack(name)) {
                group.addPreference(androidx.preference.Preference(requireContext()).apply {
                    title = "3D graphics pack"
                    summary = "Restart the game to apply or remove. No still preview."
                    isSelectable = false
                })
                return
            }
            if (name.isEmpty()) return
            group.addPreference(androidx.preference.Preference(requireContext()).apply {
                title = "Preview shader"
                summary = "Compare the same image with and without this shader."
                isPersistent = false
                setOnPreferenceClickListener {
                    if (!childFragmentManager.isStateSaved && childFragmentManager.findFragmentByTag("preview") == null) {
                        ShaderPreviewDialog.create(current).showNow(childFragmentManager, "preview")
                    }
                    true
                }
            })
            if (!name.endsWith(".glslp", true)) return
            parameterJob = lifecycleScope.launch {
                val preset = withContext(Dispatchers.IO) {
                    runCatching {
                        ExternalShader.load(rootDir, name).preset
                    }.getOrNull()
                } ?: return@launch
                if (preset.parameters.isEmpty()) return@launch
                for (p in preset.parameters) {
                    group.addPreference(androidx.preference.SeekBarPreference(requireContext()).apply {
                        title = p.label
                        isPersistent = false
                        max = Math.round((p.max - p.min) / p.step)
                        seekBarIncrement = 1
                        val initial = p.value(current.shaderParameters)
                        value = Math.round((initial - p.min) / p.step)
                        summary = initial.toString()
                        setOnPreferenceChangeListener { _, index ->
                            val next = (p.min + (index as Int) * p.step).coerceIn(p.min, p.max)
                            val saved = saveParameters(current.shaderParameters + (p.id to next))
                            if (saved) summary = next.toString()
                            saved
                        }
                    })
                }
                group.addPreference(androidx.preference.Preference(requireContext()).apply {
                    title = "Reset shader parameters"
                    setOnPreferenceClickListener {
                        if (saveParameters(emptyMap())) refreshParameters()
                        true
                    }
                })
            }
        }

        private fun writeGameSettings(): Boolean {
            if (gameId.isEmpty()) return false
            val result = runCatching { org.json.JSONObject(NativeBridge.writeGameSettings(rootDir, gameId, current.toJson().toString())) }.getOrNull()
            val saved = runCatching { org.json.JSONObject(NativeBridge.readGameSettings(rootDir, gameId)) }.getOrNull()
            val frameLimitSaved = saved != null && saved.has("frame_rate_limit") && (if (saved.isNull("frame_rate_limit")) null else saved.optString("frame_rate_limit")) == current.frameRateLimit
            val versionSaved = saved != null && (if (saved.isNull("pocketpc_version")) null else saved.optString("pocketpc_version")) == current.pocketpcVersion
            val eglFormatSaved = saved?.optString("egl_surface_format") == current.eglSurfaceFormat
            val filterSaved = saved?.optString("upscale_filter") == current.upscaleFilter &&
                saved.optString("display_shader") == current.displayShader &&
                GameSettings.parameters(saved) == current.shaderParameters
            val keyboardSaved = saved != null && (if (saved.isNull("direct_keyboard_input")) null
                else saved.optBoolean("direct_keyboard_input")) == current.directKeyboardInput
            val succeeded = keyboardSaved && result?.optBoolean("ok", false) == true && frameLimitSaved && versionSaved && eglFormatSaved && filterSaved && saved?.optString("screen") == current.screen
            if (!succeeded) {
                android.widget.Toast.makeText(context, "Could not save settings. Rebuild and install the updated native libraries and APK.", android.widget.Toast.LENGTH_LONG).show()
            }
            return succeeded
        }
    }

    companion object {
        const val EXTRA_IN_SESSION = "com.pockethle.app.EXTRA_IN_SESSION"
        const val EXTRA_GAME_ID = "com.pockethle.app.EXTRA_GAME_ID_SETTINGS"
        const val EXTRA_GAME_NAME = "com.pockethle.app.EXTRA_GAME_NAME_SETTINGS"
    }
}
