package com.pockethle.app

/**
 * Thin Kotlin facade around the Rust JNI library `libpockethle_jni.so`.
 *
 * Most native methods take the absolute path of the library root as
 * their first argument and return a JSON-encoded string. JSON is
 * used as the lingua franca to keep the FFI surface minimal — no
 * shared data classes between Rust and Kotlin.
 *
 * The session-based methods (`nativeStartGameWithDiagnostic`, `nativePollFrame`,
 * `nativeSendInput`, `nativeRequestStop`, `nativeFinishGame`) are
 * the ones [GameActivity] uses to drive the real-time emulator.
 * They do *not* round-trip JSON; they exchange a `long` opaque
 * handle and raw `ByteArray` blobs to avoid the overhead of
 * encoding the framebuffer on every poll.
 */
object NativeBridge {
    @JvmStatic fun vibOpen(): Int = VibrationHost.open()
    @JvmStatic fun vibApply(id: Int, timings: LongArray): Int = VibrationHost.apply(id, timings)
    @JvmStatic fun vibClose(id: Int) = VibrationHost.close(id)
    @JvmStatic fun httpSessionOpen(spec: String): Int = InternetHost.openSession(spec)
    @JvmStatic fun httpSessionClose(id: Int) = InternetHost.closeSession(id)
    @JvmStatic fun httpStart(id: Int, spec: String, body: ByteArray): Int = InternetHost.start(id, spec, body)
    @JvmStatic fun httpHead(id: Int): String = InternetHost.head(id)
    @JvmStatic fun httpAvailable(id: Int): Long = InternetHost.available(id)
    @JvmStatic fun httpRead(id: Int, size: Int): ByteArray = InternetHost.read(id, size)
    @JvmStatic fun httpCheckpoint(id: Int): ByteArray = InternetHost.checkpoint(id)
    @JvmStatic fun httpClose(id: Int) = InternetHost.close(id)
    @JvmStatic fun batteryStatus(): Int = BatteryHost.read()
    @JvmStatic fun displayPowerState(): Int = BatteryHost.displayPowerState()
    @JvmStatic fun deviceStatus(): Int = DeviceStatusHost.read()
    @JvmStatic fun cellularStatus(): String = DeviceStatusHost.radio()
    @JvmStatic fun smsStart(number: String, text: String): Long = SmsHost.start(number, text)
    @JvmStatic fun smsPoll(id: Long): Int = SmsHost.poll(id)
    @JvmStatic fun smsClose(id: Long) = SmsHost.close(id)
    @JvmStatic fun gpsOpen(): Int = GpsHost.open()
    @JvmStatic fun gpsRead(id: Int): ByteArray = GpsHost.read(id)
    @JvmStatic fun gpsClose(id: Int) = GpsHost.close(id)
    @JvmStatic fun camOpen(): Int = CameraHost.open()
    @JvmStatic fun camRead(id: Int): ByteArray = CameraHost.read(id)
    @JvmStatic fun camClose(id: Int) = CameraHost.close(id)
    @JvmStatic fun btSocketCall(request: String): String = RfcommHost.call(request)
    @JvmStatic fun btSocketStatus(id: Int): Int = RfcommHost.status(id)
    @JvmStatic fun btSocketRead(id: Int, count: Int, peek: Boolean): ByteArray = RfcommHost.read(id, count, peek)
    @JvmStatic fun btSocketCheckpoint(id: Int): ByteArray = RfcommHost.checkpoint(id)
    @JvmStatic fun btSocketWrite(id: Int, bytes: ByteArray): Int = RfcommHost.write(id, bytes)
    @JvmStatic fun btReady(): Int = BluetoothHost.ready()
    @JvmStatic fun btHostname(): String = BluetoothHost.hostname()
    @JvmStatic fun btScan(): String = BluetoothHost.scan()
    @JvmStatic fun btOpen(server: Boolean, address: Long, uuid: String): Int = BluetoothHost.open(server, address, uuid)
    @JvmStatic fun btStatus(id: Int): Int = BluetoothHost.status(id)
    @JvmStatic fun btRead(id: Int, count: Int): ByteArray = BluetoothHost.read(id, count)
    @JvmStatic fun btCheckpoint(id: Int): ByteArray = BluetoothHost.checkpoint(id)
    @JvmStatic fun btWrite(id: Int, bytes: ByteArray): Int = BluetoothHost.write(id, bytes)
    @JvmStatic fun btClose(id: Int) = BluetoothHost.close(id)
    init {
        System.loadLibrary("pockethle_jni")
    }

    @JvmStatic external fun renameGame(libraryRoot: String, id: String, name: String): String
    @JvmStatic external fun isGizmondoGame(libraryRoot: String, id: String): Boolean
    @JvmStatic external fun upscaleXbrz(rgba: ByteArray, width: Int, height: Int): ByteArray?
    @JvmStatic external fun analyzeGame(libraryRoot: String, id: String): String
    /** mode: -1 save, 0 merge without overwrite, 1 merge overwrite, 2 replace. */
    @JvmStatic external fun libraryBackup(libraryRoot: String, archive: String, mode: Int): String
    @JvmStatic external fun banner(): String

    @JvmStatic external fun hardwareProfiles(
        libraryRoot: String, action: String, kind: String = "", id: String = "", data: ByteArray? = null,
    ): String

    /** Returns a JSON array of [GameEntry]. */
    @JvmStatic external fun listGames(libraryRoot: String): String
    @JvmStatic external fun windowsCeProfiles(): String
    @JvmStatic external fun isColorsGame(libraryRoot: String, id: String): Boolean
    @JvmStatic external fun readGtshellOptions(libraryRoot: String, id: String): String
    @JvmStatic external fun writeGtshellOptions(libraryRoot: String, id: String, options: String): String
    @JvmStatic external fun importGtshellSms(libraryRoot: String, id: String, data: ByteArray): String
    @JvmStatic external fun colorsLanguages(libraryRoot: String, id: String): String
    @JvmStatic external fun unlockColorsTurfWars(libraryRoot: String, id: String): String

    /** Prepares an import and returns its choices/token; commit returns the imported entries. */
    @JvmStatic external fun prepareImport(libraryRoot: String, source: String): String
    @JvmStatic external fun choosePreparedImportCabinet(libraryRoot: String, token: Long, index: Int): String
    @JvmStatic external fun choosePreparedImportExecutable(libraryRoot: String, token: Long, gameId: String, index: Int): String
    @JvmStatic external fun choosePreparedImportCeProfile(libraryRoot: String, token: Long, gameId: String, profile: String): String
    @JvmStatic external fun choosePreparedImportPlatform(libraryRoot: String, token: Long, gameId: String, platform: Int): String
    @JvmStatic external fun commitPreparedImport(libraryRoot: String, token: Long, allowUpdates: Boolean): String
    @JvmStatic external fun cancelPreparedImport(libraryRoot: String, token: Long)

    @JvmStatic external fun isDemoCard(libraryRoot: String, id: String): Boolean
    @JvmStatic external fun splitDemoCard(libraryRoot: String, id: String): String

    /** Returns `{"ok":true}` on success or `{"ok":false,"error":...}`. */
    /** Stage only; commit requires explicit overwrite consent if conflicts is nonempty. */
    @JvmStatic external fun browseGameDataFolders(libraryRoot: String, id: String, destination: Int, folder: String, create: String?): String
    @JvmStatic external fun prepareGameData(libraryRoot: String, id: String, source: String, name: String, extract: Boolean, destination: Int, folder: String): String
    @JvmStatic external fun commitGameData(libraryRoot: String, token: Long, mode: Int, executable: String): String
    @JvmStatic external fun importGtshellCard(libraryRoot: String, id: String, source: String, name: String): String
    @JvmStatic external fun cancelGameData(libraryRoot: String, token: Long)

    @JvmStatic external fun removeGame(libraryRoot: String, id: String): String

    /** Returns the launcher config as JSON. */
    @JvmStatic external fun readConfig(libraryRoot: String): String

    @JvmStatic external fun cleanupCabInstallFiles(libraryRoot: String): String

    /** Persists the launcher config from a JSON blob. */
    @JvmStatic external fun writeConfigChanges(libraryRoot: String, originalJson: String, configJson: String): String

    /** Merge first-import choices without replacing unrelated settings or game data. */
    @JvmStatic external fun finishImportSetup(libraryRoot: String, choicesJson: String): String

    /** Returns the per-game settings as JSON. */
    @JvmStatic external fun displayChoices(libraryRoot: String, id: String): String
    @JvmStatic external fun saveShaderParameters(root: String, id: String, shader: String, values: String)
    @JvmStatic external fun saveShaderPreset(root: String, source: String, stem: String, values: String): String
    @JvmStatic external fun importShaderArchive(root: String, path: String): String
    @JvmStatic external fun exportCompletePack(root: String, id: String, stem: String, path: String)
    @JvmStatic external fun exportShaderItem(root: String, name: String, path: String)
    @JvmStatic external fun removeShaderItem(root: String, name: String): String
    @JvmStatic external fun graphicsPackTarget(bytes: ByteArray): String
    @JvmStatic external fun shaderPreset(name: String, descriptor: ByteArray, sources: Array<ByteArray>): String
    @JvmStatic external fun validateShaderFile(bytes: ByteArray, pack: Boolean): String

    @JvmStatic external fun readGameSettings(libraryRoot: String, id: String): String
    @JvmStatic external fun launchExecutables(libraryRoot: String, id: String, selected: String?): String

    /** Persists the per-game settings from a JSON blob. */
    @JvmStatic external fun writeGameSettings(
        libraryRoot: String,
        id: String,
        settingsJson: String,
    ): String

    // -------------------------------------------------------------------
    // Session-based emulator API. See `pocket-android-jni::runner`.
    // -------------------------------------------------------------------

    /**
     * Spawn a worker thread that drives the emulator for [id].
     * Returns JSON with an opaque handle or a startup diagnostic. Pass
     * the handle into every other `native…` call below until
     * [nativeFinishGame] is called, after which the handle is
     * invalid and **must not** be passed back in.
     */
    @JvmStatic external fun nativeActiveSync(handle: Long, action: String, local: String, remote: String): String
    @JvmStatic external fun nativeRequestSnapshot(handle: Long, restore: Boolean): Boolean
    @JvmStatic external fun nativePollSnapshotNotice(handle: Long): String?
    @JvmStatic external fun nativeStartGameWithDiagnostic(libraryRoot: String, id: String, presentation: Long = 0): String

    /** Changed images per second, or -1 before the first change. */
    @JvmStatic external fun nativePublishedImageIps(handle: Long): Float


    const val MEDIA_PLAY_PAUSE = 0
    const val MEDIA_STOP = 1
    const val MEDIA_REWIND = 2
    const val MEDIA_FORWARD = 3

    @JvmStatic external fun nativeWaitCursor(handle: Long): Int
    @JvmStatic external fun nativeSystemMedia(handle: Long): String?
    @JvmStatic external fun nativeSystemMediaCommand(handle: Long, command: Int)

    /** GL-thread only; query 0 probes support without reading a result. */
    @JvmStatic external fun nativeCreatePresentation(): Long
    @JvmStatic external fun nativeCapturePresentationRoot(id: Long): Boolean
    @JvmStatic external fun nativeAttachPresentation(id: Long, cpuFilter: Boolean): Boolean
    @JvmStatic external fun nativeDetachPresentation(id: Long)
    @JvmStatic external fun nativeClosePresentation(id: Long)
    @JvmStatic external fun nativePresentationFilters(id: Long, cpu: Boolean, depth: Boolean)
    @JvmStatic external fun nativeReleasePresentationFrame(id: Long)
    @JvmStatic external fun nativeDrawPresentation(id: Long, renderer: Any): Boolean
    @JvmStatic external fun nativeSharedDisplayShader(): String
    @JvmStatic external fun nativeRgb565DisplayShader(): String

    /**
     * Poll for the latest framebuffer the worker has produced.
     * Returns `null` if no new frame is available, or a flat byte
     * array `[w0 w1 w2 w3 h0 h1 h2 h3 r0 g0 b0 a0 r1 g1 b1 a1 …]`
     * (width and height as little-endian `u32`).
     */
    @JvmStatic external fun nativePollFrame(handle: Long): ByteArray?

    /** Guest audio format packed as `(sampleRate << 16) | channels`. */
    @JvmStatic external fun nativeAudioFormat(handle: Long): Long

    /** Pull up to [maxSamples] interleaved signed 16-bit PCM samples. */
    @JvmStatic external fun nativePollAudio(handle: Long, maxSamples: Int): ShortArray?

    /** Pending missing-dependency diagnostic, once per DLL and process. */
    @JvmStatic external fun nativePollDependencyNotice(handle: Long): String?
    @JvmStatic external fun nativePollGpsNotice(handle: Long): String?
    /** `1` while the worker is running, `0` after it exits. */
    @JvmStatic external fun nativeIsRunning(handle: Long): Int

    /**
     * Forward a single input event into the running emulator.
     *
     * @param kind one of [INPUT_KEY_DOWN], [INPUT_KEY_UP],
     *   [INPUT_POINTER_DOWN], [INPUT_POINTER_UP].
     * @param a virtual-key code (Win32 VK_*) for KEY_*; X
     *   coordinate (in 240×320 game space) for POINTER_*.
     * @param b ignored for KEY_*; Y coordinate for POINTER_*.
     */
    const val INPUT_KEYBOARD_ROTATION = 5

    @JvmStatic external fun nativeSetAccelerometer(present: Boolean, x: Float, y: Float, z: Float)

    @JvmStatic external fun nativeSendInput(
        handle: Long,
        kind: Int,
        a: Int,
        b: Int,
    ): Int

    /** Ask the worker to stop at the next slice boundary. */
    @JvmStatic external fun nativeRequestStop(handle: Long)

    /**
     * Join the worker thread, free the session, and return the
     * JSON summary and optional diagnostic. After this call the handle is
     * invalid and **must not** be passed back in.
     */
    @JvmStatic external fun nativeFinishGame(handle: Long): String

    const val INPUT_TOUCH_STEERING: Int = 7
    const val INPUT_STYLUS_AIM: Int = 6
    const val INPUT_KEY_DOWN: Int = 0
    const val INPUT_KEY_UP: Int = 1
    const val INPUT_POINTER_DOWN: Int = 2
    const val INPUT_POINTER_UP: Int = 3
    const val INPUT_POINTER_MOVE: Int = 4
    const val INPUT_TEXT: Int = 8
    const val INPUT_RIGHT_DOWN: Int = 9
    const val INPUT_RIGHT_UP: Int = 10
    const val INPUT_MOUSE_WHEEL: Int = 11
    const val INPUT_MOUSE_HOVER: Int = 12
}
