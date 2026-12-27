package com.pockethle.app

import org.json.JSONArray
import org.json.JSONObject

/**
 * Mirror of `pocket_library::GameEntry` on the Kotlin side. Built by
 * parsing the JSON blob returned from [NativeBridge.listGames].
 */
data class GameEntry(
    val id: String,
    val displayName: String,
    val provider: String?,
    val executable: String,
    val sourceCab: String,
    val importedAt: Long,
    val icon: String?,
    val settings: GameSettings,
    val titleId: String? = null,
    val screenWidth: Int = 240,
    val screenHeight: Int = 320,
    val graphicsApi: String? = null,
    val targetLabel: String? = null,
    val customSettings: Boolean = false,
    val isGizmondo: Boolean = false,
    val isWindowsCe: Boolean = false,
    val isGizmondoShell: Boolean = false,
) {
    val supportsActSync: Boolean
        get() = isWindowsCe || isGizmondoShell

    val storageCategory: String
        get() = when {
            isWindowsCe -> "winceos"
            isGizmondoShell -> "apps"
            else -> "games"
        }

    companion object {
        fun fromJson(obj: JSONObject): GameEntry {
            val settingsObj = obj.optJSONObject("settings") ?: JSONObject()
            return GameEntry(
                id = obj.getString("id"),
                screenWidth = obj.optInt("screen_width",240),
                screenHeight = obj.optInt("screen_height",320),
                customSettings = obj.optBoolean("custom_settings", false),
                isWindowsCe = obj.optString("platform") == "windows_ce",
                isGizmondoShell = obj.optString("platform") == "gizmondo_shell",
                isGizmondo = obj.optBoolean("is_gizmondo", false),
                targetLabel = obj.optString("target_label").takeUnless { obj.isNull("target_label") },
                graphicsApi = obj.optString("graphics_api").takeIf { !obj.isNull("graphics_api") && it.isNotBlank() },
                displayName = obj.getString("display_name"),
                titleId = obj.optString("title_id").takeIf { !obj.isNull("title_id") && it.isNotEmpty() },
                provider = obj.optString("provider").takeIf { !obj.isNull("provider") && it.isNotEmpty() },
                executable = obj.getString("executable"),
                sourceCab = obj.getString("source_cab"),
                importedAt = obj.optLong("imported_at"),
                icon = obj.optString("icon").takeIf { !obj.isNull("icon") && it.isNotEmpty() },
                settings = GameSettings.fromJson(settingsObj),
            )
        }

        fun listFromJson(json: String): List<GameEntry> {
            val arr = JSONArray(json)
            val out = ArrayList<GameEntry>(arr.length())
            for (i in 0 until arr.length()) {
                out.add(fromJson(arr.getJSONObject(i)))
            }
            return out
        }
    }
}

enum class TiltInput(val id: String, val label: String) {
    ACCELEROMETER("accelerometer", "Use physical accelerometer"),
    LEFT_RIGHT("left_right", "Simulate left/right tilt with arrows"),
    FOUR_DIRECTIONS("four_directions", "Simulate tilt in four directions with arrows");

    companion object {
        fun fromId(id: String): TiltInput? = values().firstOrNull { it.id == id }
    }
}

internal object PresentationFilters {
    const val DEFAULT = "none"
    private val labels = mapOf(
        DEFAULT to "No filter",
        "reconstruction" to "Reconstruction",
        "smaa" to "SMAA",
        "smaa_soft" to "SMAA Soft",
        "xbrz" to "xBRZ",
        "bicubic" to "Bicubic",
        "lanczos" to "Lanczos",
        "bilinear" to "Bilinear",
        "nearest" to "Nearest",
    )
    val ids = labels.keys.toList()
    fun label(id: String): String = labels.getValue(id)
}

data class GameSettings(
    val cpuBackend: String, // "stub" or "unicorn"
    val maxSlices: Long,
    val instructionsPerSlice: Long,
    val screen: String,
    /**
     * Mirrors `pocket_library::RotationPref`: `"none"`, `"cw90"`,
     * `"half"`, `"ccw90"`. Presentation only — the guest still renders
     * at whatever `screen` says, which is what makes it usable for a
     * landscape-designed game (JumpyBall, Asphalt 2) that only draws
     * correctly when it believes it is on a 240x320 portrait panel:
     * keep the guest portrait and turn the *picture* instead.
     */
    val rotation: String,
    val frameRateLimit: String? = null,
    val upscaleFilter: String = PresentationFilters.DEFAULT,
    val displayShader: String = "",
    val graphicsPack: String = "",
    val shaderParameters: Map<String, Float> = emptyMap(),
    val gpuCompatibilityProfile: String = "generic",
    val windowsCe: String? = null,
    val directKeyboardInput: Boolean? = null,
    val dpadDeadzone: String = "large",
    val pocketpcTouchSteering: Boolean = false,
    val pocketpcTiltInput: TiltInput? = null,
    val accelerometerArrows: String = "disabled",
    val accelerometerOutput: String = "arrows",
    val pocketpcControls: String? = null,
    val pocketpcSwapButtonGroups: Boolean = false,
    val pocketpcPhoneSoftkeys: Boolean = false,
    val pocketpcStylusGridJson: String = "{}",
    val pocketpcOwnerName: String = "",
    val pocketpcDeviceName: String = "",
    val pocketpcDeviceId: String = "",
    val pocketpcPresetId: String = "",
    val pocketpcOemInfo: String = "",
    val pocketpcRandomSeed: String = "",
    val pocketpcPlatformType: String = "",
    val pocketpcVersion: String? = null,
    val pocketpcGapiColumns: Boolean = false,
    val eglSurfaceFormat: String = "auto",
    val storageCardDir: String? = null,
    val originalJson: String = "{}",
    val imageEntry: Boolean? = null,
) {
    val isCeImage get() = imageEntry ?: (windowsCe != null)

    fun toJson(): JSONObject = JSONObject(originalJson).apply {
        remove("is_windows_ce")
        remove("optimizations")
        remove("anisotropic_filtering")
        optJSONObject("stylus_stick")?.apply { remove("enabled");remove("controller") }
        put("frame_rate_limit", frameRateLimit ?: JSONObject.NULL)
        remove("gpu_renderer")
        put("gpu_compatibility_profile", gpuCompatibilityProfile)
        put("windows_ce", windowsCe ?: JSONObject.NULL)
        put("direct_keyboard_input", directKeyboardInput)
        put("dpad_deadzone", dpadDeadzone)
        put("cpu_backend", cpuBackend)
        put("max_slices", maxSlices)
        put("instructions_per_slice", instructionsPerSlice)
        remove("halt_on_unimplemented")
        put("screen", screen)
        put("rotation", rotation)
        put("upscale_filter", upscaleFilter)
        put("display_shader", displayShader)
        put("graphics_pack", graphicsPack)
        put("shader_parameters", JSONObject(shaderParameters))
        put("pocketpc_touch_steering", pocketpcTouchSteering)
        put("pocketpc_tilt_input", pocketpcTiltInput?.id ?: JSONObject.NULL)
        put("accelerometer_arrows", accelerometerArrows)
        put("accelerometer_output", accelerometerOutput)
        put("pocketpc_controls", pocketpcControls ?: JSONObject.NULL)
        put("pocketpc_swap_button_groups", pocketpcSwapButtonGroups)
        put("pocketpc_phone_softkeys", pocketpcPhoneSoftkeys)
        put("pocketpc_stylus_grid", JSONObject(pocketpcStylusGridJson))
        put("pocketpc_owner_name", pocketpcOwnerName)
        put("pocketpc_device_name", pocketpcDeviceName)
        put("pocketpc_device_id", pocketpcDeviceId)
        put("pocketpc_preset_id", pocketpcPresetId)
        put("pocketpc_oem_info", pocketpcOemInfo)
        put("pocketpc_random_seed", pocketpcRandomSeed)
        put("pocketpc_platform_type", pocketpcPlatformType)
        put("pocketpc_version", pocketpcVersion)
        put("pocketpc_gapi_columns", pocketpcGapiColumns)
        remove("pocketpc_egl_rgba8888_only")
        put("egl_surface_format", eglSurfaceFormat)
        if (storageCardDir == null) remove("storage_card_dir") else put("storage_card_dir", storageCardDir)
    }

    fun directKeyboard(isWindowsCe: Boolean = isCeImage) = directKeyboardInput ?: isWindowsCe

    fun controlsMode() = when {
        directKeyboard() -> "direct"
        isCeImage -> "normal"
        else -> pocketpcControls ?: if (pocketpcTouchSteering) "zones" else "normal"
    }

    fun withControlsMode(mode: String): GameSettings {
        val direct = mode == "direct"
        val updated = copy(directKeyboardInput = direct.takeIf { it != isCeImage })
        return if (direct) updated else updated.copy(
            pocketpcControls = mode, pocketpcTouchSteering = mode == "zones"
        )
    }

    fun controlsDescription() = when(controlsMode()) {
        "direct" -> "Send physical keys to the guest. Only the orange system buttons stay visible."
        "zones" -> "Arrows / D-pad hold fixed touch zones; left-stick tilt positions the touch progressively, including diagonals. Release returns to the centre. Other buttons work normally.\nExample: steer in Racing Days."
        "grid" -> "Map keys, controller buttons or stick directions to touch zones. Hold to press; release to lift. Only assigned inputs are replaced; the last held zone takes priority.\nExample: map Tomb Raider's on-screen actions to controller buttons."
        else -> "Standard keyboard/controller bindings and touch controls. No button is converted into a screen-zone press."
    } + "\nFollows screen rotation. Applies at the next game launch."

    companion object {
        fun default(): GameSettings = GameSettings(
            cpuBackend = "unicorn",
            maxSlices = 50_000_000L,
            instructionsPerSlice = 1_000_000L,
            screen = "portrait",
            rotation = "none",
        )

        fun parameters(obj: JSONObject): Map<String, Float> {
            val params = obj.optJSONObject("shader_parameters") ?: return emptyMap()
            return params.keys().asSequence().associateWith { params.optDouble(it).toFloat() }
                .filterValues { it.isFinite() }
        }

        fun fromJson(obj: JSONObject): GameSettings = GameSettings(
            shaderParameters = parameters(obj),
            cpuBackend = obj.optString("cpu_backend", "unicorn"),
            maxSlices = obj.optLong("max_slices", 50_000_000L),
            instructionsPerSlice = obj.optLong("instructions_per_slice", 1_000_000L),
            screen = obj.optString("screen", "portrait"),
            rotation = obj.optString("rotation", "none").ifEmpty { "none" },
            graphicsPack = obj.optString("graphics_pack"),
            displayShader = obj.optString("display_shader"),
            upscaleFilter = obj.optString("upscale_filter").takeIf { it in PresentationFilters.ids }
                ?: PresentationFilters.DEFAULT,
            dpadDeadzone = obj.optString("dpad_deadzone", "large"),
            frameRateLimit = if (obj.isNull("frame_rate_limit")) null else obj.optString("frame_rate_limit", "unlimited").takeUnless { it == "inherit" },
            pocketpcTouchSteering = obj.optBoolean("pocketpc_touch_steering", false),
            pocketpcTiltInput = TiltInput.fromId(obj.optString("pocketpc_tilt_input")),
            accelerometerOutput = obj.optString("accelerometer_output", "arrows").takeIf { it in listOf("arrows", "stick") } ?: "arrows",
            accelerometerArrows = obj.optString("accelerometer_arrows", "disabled").takeIf { it in listOf("disabled", "low", "medium", "high") } ?: "disabled",
            pocketpcControls = if(obj.isNull("pocketpc_controls")) null else obj.optString("pocketpc_controls"),
            pocketpcSwapButtonGroups = obj.optBoolean("pocketpc_swap_button_groups", false),
            pocketpcPhoneSoftkeys = obj.optBoolean("pocketpc_phone_softkeys", false),
            pocketpcStylusGridJson = obj.optJSONObject("pocketpc_stylus_grid")?.toString() ?: "{}",
            pocketpcOwnerName = obj.optString("pocketpc_owner_name", ""),
            pocketpcDeviceName = obj.optString("pocketpc_device_name", ""),
            pocketpcDeviceId = obj.optString("pocketpc_device_id", ""),
            pocketpcPresetId = obj.optString("pocketpc_preset_id", ""),
            pocketpcOemInfo = obj.optString("pocketpc_oem_info", ""),
            pocketpcRandomSeed = obj.optString("pocketpc_random_seed", ""),
            pocketpcPlatformType = obj.optString("pocketpc_platform_type", ""),
            pocketpcVersion = if (obj.isNull("pocketpc_version")) null else obj.optString("pocketpc_version"),
            pocketpcGapiColumns = obj.optBoolean("pocketpc_gapi_columns", false),
            eglSurfaceFormat = obj.optString("egl_surface_format").ifEmpty {
                if (obj.optBoolean("pocketpc_egl_rgba8888_only")) "rgba8888_only" else "auto"
            },
            directKeyboardInput = if (obj.isNull("direct_keyboard_input")) null else obj.getBoolean("direct_keyboard_input"),
            imageEntry = if (obj.isNull("is_windows_ce")) null else obj.getBoolean("is_windows_ce"),
            windowsCe = if (obj.isNull("windows_ce")) null else obj.optString("windows_ce").ifEmpty { null },
            gpuCompatibilityProfile = when (val profile = obj.optString("gpu_compatibility_profile", "generic")) {
                "generic", "nvidia_goforce5500", "intel2700g", "adreno200" -> profile
                "qualcomm_snapdragon" -> "adreno200"
                else -> "generic"
            },
            storageCardDir = if (obj.isNull("storage_card_dir")) null else obj.optString("storage_card_dir"),
            originalJson = obj.toString(),
        )
    }
}

data class LauncherConfig(
    val frameRateLimit: String = "60",
    val schemaVersion: Int,
    val defaultCpuBackend: String,
    val verbosity: Int,
    val gpuRenderer: Boolean = true,
    val experimentalVfp: Boolean = false,
    val glesInternalResolution: Int = 1,
    val lastImportDir: String?,
    val showFps: Boolean,
    val showIps: Boolean = false,
    val showCpuGpu: Boolean = false,
    val fullscreen: Boolean,
    val fullscreenMode: String,
    val orientation: String,
    /** Mirrors `LauncherConfig::show_backend_log` — whether the
     * in-game status panel ("Backend: Unicorn (ARM)…") is drawn. */
    val showBackendLog: Boolean,
    val bluetoothEnabled: Boolean = true,
    val cameraEnabled: Boolean = true,
    val gpsEnabled: Boolean = true,
    val telephonyEnabled: Boolean = false,
    val simulatedRadioEnabled: Boolean = false,
    val gpsFixedEnabled: Boolean = false,
    val gpsFixedRandom: Boolean = false,
    val gpsFixedLatitude: Double = 0.0,
    val gpsFixedLongitude: Double = 0.0,
    val originalJson: String = "{}",
    val gprsEnabled: Boolean = true,
    val colorsServerUrl: String = "https://vps-50cdd0fc.vps.ovh.ca",
    val colorsTerminalId: String = "",
    val colorsLanguage: String = "english",
    /** Mirrors `LauncherConfig::controls_opacity`, 0.1..=1.0. */
    val controlsOpacity: Float,
    val pocketpcControlsSize: String = "normal",
    val pocketpcTouchLayout: String = "classic",
    val pocketpcTiltInput: TiltInput = TiltInput.ACCELEROMETER,
    val gizmondoControlsSize: String = "normal",
    val pocketpcProcessor: String = "arm",
    val pocketpcGpuTiming: Boolean = false,
    val gizmondoRealSpeed: Boolean = false,
    val gizmondoMaximizeScreen: Boolean = false,
    /**
     * The keybinding list exactly as it came out of `config.json`,
     * carried through untouched.
     *
     * Android has no rebinding UI yet, but the desktop launcher stores
     * its host-key map in the same `config.json`; re-emitting whatever
     * we read keeps an Android settings change from wiping the
     * bindings a user set up on the PC. `null` means the file had none,
     * in which case we leave the key out and let serde's `default`
     * fill it in.
     */
    val keybindingsJson: String?,
) {
    val glesResolutionScale: Int
        get() = when (glesInternalResolution) {
            2, 3 -> 2
            4, 6 -> 3
            5, 7 -> 4
            else -> 1
        }

    val glesResolutionAllSizes: Boolean
        get() = glesInternalResolution == 2 || glesInternalResolution in 6..7

    fun withGlesResolution(scale: Int, allSizes: Boolean): LauncherConfig {
        val policy = when (scale) {
            2 -> if (allSizes) 2 else 3
            3 -> if (allSizes) 6 else 4
            4 -> if (allSizes) 7 else 5
            else -> 1
        }
        return copy(glesInternalResolution = policy)
    }

    fun toJson(): JSONObject = JSONObject(originalJson).apply {
        remove("pocketpc_intel2700g_depth_bias")
        remove("pocketpc_nv_combiners")
        remove("android_display_scale") // Discard the removed manual presentation preference.
        remove("upscale_filter") // The filter belongs to the application settings.
        remove("optimizations")
        remove("anisotropic_filtering")
        optJSONObject("stylus_stick")?.apply { remove("enabled");remove("controller") }
        put("frame_rate_limit", frameRateLimit)
        put("schema_version", schemaVersion)
        put("default_cpu_backend", defaultCpuBackend)
        put("verbosity", verbosity)
        put("gpu_renderer", gpuRenderer)
        put("experimental_vfp", experimentalVfp)
        put("gles_internal_resolution", glesInternalResolution)
        if (lastImportDir != null) put("last_import_dir", lastImportDir) else put("last_import_dir", JSONObject.NULL)
        put("show_fps", showFps)
        put("show_ips", showIps)
        put("show_cpu_gpu", showCpuGpu)
        put("fullscreen", fullscreen)
        put("fullscreen_mode", fullscreenMode)
        put("orientation", orientation)
        put("show_backend_log", showBackendLog)
        put("bluetooth_enabled", bluetoothEnabled)
        put("camera_enabled", cameraEnabled)
        put("gps_enabled", gpsEnabled)
        put("telephony_enabled", telephonyEnabled)
        put("simulated_radio_enabled", simulatedRadioEnabled)
        put("gps_fixed_enabled", gpsFixedEnabled)
        put("gps_fixed_random", gpsFixedRandom)
        put("gps_fixed_latitude", gpsFixedLatitude)
        put("gps_fixed_longitude", gpsFixedLongitude)
        put("gprs_enabled", gprsEnabled)
        put("colors_server_url", colorsServerUrl)
        put("colors_terminal_id", colorsTerminalId)
        put("colors_language", colorsLanguage)
        put("controls_opacity", controlsOpacity.toDouble())
        put("android_pocketpc_controls_size", pocketpcControlsSize)
        put("android_pocketpc_touch_layout", pocketpcTouchLayout)
        put("pocketpc_tilt_input", pocketpcTiltInput.id)
        put("android_gizmondo_controls_size", gizmondoControlsSize)
        put("pocketpc_processor", pocketpcProcessor)
        put("pocketpc_gpu_timing", pocketpcGpuTiming)
        put("gizmondo_real_speed", gizmondoRealSpeed)
        put("android_gizmondo_maximize_screen", gizmondoMaximizeScreen)
        if (keybindingsJson != null) {
            runCatching { put("keybindings", JSONArray(keybindingsJson)) }
        }
    }

    companion object {
        fun default(): LauncherConfig = LauncherConfig(
            schemaVersion = 1,
            defaultCpuBackend = "unicorn",
            verbosity = 1,
            lastImportDir = null,
            showFps = true,
            fullscreen = false,
            fullscreenMode = "with_controls",
            orientation = "auto",
            showBackendLog = true,
            controlsOpacity = 1.0f,
            keybindingsJson = null,
        )

        fun fromJson(obj: JSONObject): LauncherConfig = LauncherConfig(
            schemaVersion = obj.optInt("schema_version", 1),
            defaultCpuBackend = obj.optString("default_cpu_backend", "unicorn"),
            verbosity = obj.optInt("verbosity", 1),
            gpuRenderer = obj.optBoolean("gpu_renderer", true),
            experimentalVfp = obj.optBoolean("experimental_vfp", false),
            frameRateLimit = obj.optString("frame_rate_limit", "60").takeIf { it in listOf("10","15","20","30","45","60","120","unlimited") } ?: "60",
            glesInternalResolution = obj.optInt("gles_internal_resolution", 1).takeIf { it in 1..7 } ?: 1,
            lastImportDir = obj.optString("last_import_dir").takeIf { !obj.isNull("last_import_dir") && it.isNotEmpty() },
            showFps = obj.optBoolean("show_fps", true),
            showIps = obj.optBoolean("show_ips", false),
            showCpuGpu = obj.optBoolean("show_cpu_gpu", false),
            fullscreen = obj.optBoolean("fullscreen", false),
            fullscreenMode = obj.optString("fullscreen_mode", "with_controls"),
            orientation = obj.optString("orientation", "auto"),
            showBackendLog = obj.optBoolean("show_backend_log", true),
            bluetoothEnabled = obj.optBoolean("bluetooth_enabled", false),
            cameraEnabled = obj.optBoolean("camera_enabled", false),
            gpsEnabled = obj.optBoolean("gps_enabled", false),
            telephonyEnabled = obj.optBoolean("telephony_enabled", false),
            simulatedRadioEnabled = obj.optBoolean("simulated_radio_enabled", false),
            gpsFixedEnabled = obj.optBoolean("gps_fixed_enabled", false),
            gpsFixedRandom = obj.optBoolean("gps_fixed_random", false),
            gpsFixedLatitude = obj.optDouble("gps_fixed_latitude", 0.0),
            gpsFixedLongitude = obj.optDouble("gps_fixed_longitude", 0.0),
            originalJson = obj.toString(),
            gprsEnabled = obj.optBoolean("gprs_enabled", true),
            colorsServerUrl = obj.optString("colors_server_url", "").ifBlank { "https://vps-50cdd0fc.vps.ovh.ca" },
            colorsTerminalId = obj.optString("colors_terminal_id", ""),
            colorsLanguage = obj.optString("colors_language", "english").takeIf { it in listOf("english", "french", "german", "italian", "spanish") } ?: "english",
            pocketpcProcessor = obj.optString("pocketpc_processor", "arm"),
            pocketpcGpuTiming = obj.optBoolean("pocketpc_gpu_timing", false),
            gizmondoRealSpeed = obj.optBoolean("gizmondo_real_speed", false),
            gizmondoMaximizeScreen = obj.optBoolean("android_gizmondo_maximize_screen", false),
            gizmondoControlsSize = obj.optString("android_gizmondo_controls_size", "normal").takeIf { it == "normal" || it == "big" } ?: "normal",
            pocketpcTiltInput = TiltInput.fromId(obj.optString("pocketpc_tilt_input")) ?: TiltInput.ACCELEROMETER,
            pocketpcTouchLayout = obj.optString("android_pocketpc_touch_layout", "classic").takeIf { it == "classic" || it == "controller" } ?: "classic",
            pocketpcControlsSize = obj.optString("android_pocketpc_controls_size", "normal").takeIf { it == "normal" || it == "big" } ?: "normal",
            controlsOpacity = obj.optDouble("controls_opacity", 1.0).toFloat()
                .coerceIn(0.1f, 1.0f),
            keybindingsJson = obj.optJSONArray("keybindings")?.toString(),
        )
    }
}

/** Keep the original entries and catalogue order for launch and per-game actions. */
internal fun List<GameEntry>.libraryResults(ce: Boolean, gizmondo: Boolean, query: String): List<GameEntry> {
    val needle = query.trim()
    return filter {
        val inTab = if (ce) it.isWindowsCe else !it.isWindowsCe && it.isGizmondo == gizmondo
        inTab && it.displayName.contains(needle, ignoreCase = true)
    }
}
