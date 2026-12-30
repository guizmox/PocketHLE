package com.pockethle.app

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import android.text.method.LinkMovementMethod
import android.text.util.Linkify
import android.view.KeyEvent
import android.view.Menu
import android.view.MenuItem
import android.view.MotionEvent
import android.view.View
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.widget.SearchView
import androidx.appcompat.widget.Toolbar
import androidx.lifecycle.lifecycleScope
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import com.google.android.material.floatingactionbutton.FloatingActionButton
import com.google.android.material.snackbar.Snackbar
import kotlinx.coroutines.Job
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

/**
 * Library screen — heavily inspired by
 * [j2me-loader](https://github.com/nikita36078/j2me-loader): a
 * RecyclerView of game cards, a "+" floating action button to import a
 * new `.CAB`, and per-card overflow menu (Run / Settings / Remove).
 */
class MainActivity : HostKeyActivity() {

    private lateinit var addDataModel: AddDataModel
    private var dataDialog: AddDataDialog? = null
    private val addDataPicker = registerForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.OpenDocument(),
    ) { uri ->
        val id = pendingDataGameId
        pendingDataGameId = null
        if (uri != null && id != null) addDataModel.select(uri, id)
    }

    private var pendingDataGameId: String? = null

    private fun pickData(entry: GameEntry) {
        if (!libraryBusy && !firstImportActive && addDataModel.step.value == AddDataModel.Step.Idle) {
            pendingDataGameId = entry.id
            addDataPicker.launch(arrayOf("*/*"))
        }
    }

    private fun showDataStep(step: AddDataModel.Step) {
        dataDialog?.dismiss()
        dataDialog = null
        if (step == AddDataModel.Step.Idle) {
            refreshLibrary()
            showNextImportOptions()
            showReleaseUpdate()
            return
        }
        if (step is AddDataModel.Step.Notice && step.success && step.launchOptions != null) {
            importOptionsQueue.addLast(step.launchOptions)
            addDataModel.cancel()
            return
        }
        val dialog = AddDataDialog(this, ::handleHostKeyEvent)
        dataDialog = dialog
        dialog.setCanceledOnTouchOutside(false)
        when (step) {
            AddDataModel.Step.Busy -> {
                dialog.setTitle("Add/Replace Data")
                dialog.setMessage("Please wait…")
                dialog.setCancelable(false)
                dialog.controllerCancel = false
            }
            is AddDataModel.Step.Destination -> {
                dialog.setTitle("Choose data destination")
                val game = libraryGames.firstOrNull { it.id == step.gameId }
                    ?: return addDataModel.cancel()
                val options = AddDataModel.Destination.options(game)
                val labels = options.map {
                    if (it == AddDataModel.Destination.DEVICE_ROOT && !game.isWindowsCe) "Device Root (shared)" else it.label
                }
                dialog.setChoices(labels) { index ->
                    addDataModel.chooseDestination(options[index])
                }
                dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ -> addDataModel.cancel() }
            }
            is AddDataModel.Step.Folder -> {
                val location = if (step.path.isEmpty()) step.destination.label
                    else "${step.destination.label}/${step.path}"
                dialog.setTitle(location)
                val parent = if (step.path.isEmpty()) emptyList() else listOf("Up one folder")
                dialog.setChoices(listOf("Use this folder", "New folder") + parent + step.children) { index ->
                    when {
                        index == 0 -> addDataModel.useFolder()
                        index == 1 -> addDataModel.newFolder()
                        index <= parent.size + 1 -> addDataModel.chooseFolder(step.path.substringBeforeLast('/', ""))
                        else -> {
                            val name = step.children[index - parent.size - 2]
                            val path = if (step.path.isEmpty()) name else "${step.path}/$name"
                            addDataModel.chooseFolder(path)
                        }
                    }
                }
                dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ -> addDataModel.cancel() }
            }
            is AddDataModel.Step.NewFolder -> {
                val input = android.widget.EditText(this).apply {
                    hint = "Folder name"
                    isSingleLine = true
                }
                dialog.setTitle("New folder")
                dialog.setView(input)
                dialog.setButton(android.content.DialogInterface.BUTTON_POSITIVE, "Create") { _, _ ->
                    addDataModel.finishFolder(input.text.toString())
                }
                dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ ->
                    addDataModel.finishFolder(null)
                }
                dialog.setOnShowListener { input.requestFocus() }
            }
            is AddDataModel.Step.Zip -> {
                dialog.setTitle("Add/Replace Data — ZIP archive")
                dialog.setMessage("Extract the ZIP contents into the selected folder, or copy the ZIP file unchanged?")
                dialog.setButton(android.content.DialogInterface.BUTTON_POSITIVE, "Extract contents") { _, _ -> addDataModel.chooseZip(true) }
                dialog.setButton(android.content.DialogInterface.BUTTON_NEUTRAL, "Copy ZIP unchanged") { _, _ -> addDataModel.chooseZip(false) }
                dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ -> addDataModel.cancel() }
            }
            is AddDataModel.Step.Executable -> {
                dialog.setTitle("Choose application executable")
                val choices = listOf("Keep current executable") + step.paths
                dialog.setChoices(choices) { position -> addDataModel.chooseExecutable(if (position == 0) null else step.paths[position - 1]) }
                dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ -> addDataModel.cancel() }
            }
            is AddDataModel.Step.Overwrite -> {
                dialog.setTitle("Replace existing data?")
                val instructions = buildString {
                    append("Destination — ${step.folder}\n\nMerge replaces the conflicts below.")
                    if (step.canReplaceFolder) {
                        append(" Clearing the folder removes all its writable files and subfolders before import. Read-only files remain available.")
                    }
                }
                dialog.setMessage("$instructions\n\n" + step.paths.joinToString("\n"))
                dialog.setButton(android.content.DialogInterface.BUTTON_POSITIVE, "Merge") { _, _ -> addDataModel.confirmOverwrite() }
                if (step.canReplaceFolder) {
                    dialog.setButton(android.content.DialogInterface.BUTTON_NEUTRAL, "Clear folder and import") { _, _ -> addDataModel.confirmReplaceFolder() }
                }
                dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ -> addDataModel.cancel() }
            }
            is AddDataModel.Step.Notice -> {
                dialog.setTitle(if (step.success) "Add/Replace Data complete" else "Add/Replace Data failed")
                dialog.setMessage(step.message)
                dialog.setButton(android.content.DialogInterface.BUTTON_POSITIVE, "Close") { _, _ -> addDataModel.cancel() }
            }
            AddDataModel.Step.Idle -> return
        }
        dialog.setOnCancelListener {
            if (step is AddDataModel.Step.NewFolder) addDataModel.finishFolder(null)
            else addDataModel.cancel()
        }
        dialog.show()
        applyHostFullscreen(dialog.window!!)
        if (step is AddDataModel.Step.NewFolder) return
        if (step is AddDataModel.Step.Overwrite) {
            dialog.configureDecision(AlertDialog.BUTTON_POSITIVE, AlertDialog.BUTTON_NEUTRAL)
        } else dialog.getButton(AlertDialog.BUTTON_POSITIVE)?.requestFocus()
    }



    private lateinit var adapter: GameAdapter
    private var ceTab = false
    private var gizmondoTab = true
    private var libraryQuery = ""
    private var searchItem: MenuItem? = null
    private var libraryGames: List<GameEntry> = emptyList()
    private var libraryLoad: Job? = null
    private var refreshPending = false
    private var libraryBusy = false
    private var pendingReleaseUpdate: ReleaseUpdates.Update? = null
    private var busyDialog: AlertDialog? = null
    private lateinit var recycler: RecyclerView
    private lateinit var emptyState: TextView
    private lateinit var rootDir: String
    private var colorsGpsRequest: DevicePositionRequest? = null
    private var cancelColorsGpsFill: (() -> Unit)? = null
    private var pendingGpsFill: (() -> Unit)? = null
    private val gpsFillPermissions = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { grants ->
        val fill = pendingGpsFill
        pendingGpsFill = null
        if (grants.values.any { it }) fill?.invoke()
        else if (fill != null) android.widget.Toast.makeText(this, "Location permission denied", android.widget.Toast.LENGTH_LONG).show()
    }

    override fun onStop() {
        cancelColorsGpsFill?.invoke()
        super.onStop()
    }

    private val firstImportQueue = java.util.ArrayDeque<String>()
    private var firstImportDialog: ImportSetupDialog? = null
    private var firstImportLoading = false
    private var restoredFirstImport: JSONObject? = null
    private val firstImportActive: Boolean
        get() = firstImportQueue.isNotEmpty() || firstImportDialog != null || firstImportLoading

    private val importOptionsQueue = java.util.ArrayDeque<JSONObject>()
    private var importOptionsDialog: AlertDialog? = null
    private var confirmingImportNames = false
    private var nameDialog: AlertDialog? = null
    private var waitingForImportSettings = false
    private val importSettings = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        waitingForImportSettings = false
        showNextImportOptions()
    }

    private val importGame = registerForActivityResult(
        ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri != null) handleImport(uri)
    }

    private val backupPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
        if (allowed) saveLibraryBackup()
        else Snackbar.make(recycler, "Downloads permission denied. Backup cancelled.", Snackbar.LENGTH_LONG).show()
    }
    private val restoreBackup = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            AlertDialog.Builder(this).setOnKeyListener(DialogMenuKeys()).setTitle("Restore library backup")
                .setItems(arrayOf("Merge (no overwrite)", "Merge (overwrite)", "Replace — remove existing files")) { _, mode ->
                    runLibraryBackup("Validating and restoring backup…") {
                        LibraryBackup.restore(this@MainActivity, rootDir, uri, mode)
                        "Library restored. Fully close and reopen PocketHLE to reload hardware profiles."
                    }
                }.setNegativeButton(android.R.string.cancel, null).show()
        }
    }

    private fun saveLibraryBackup() {
        if (android.os.Build.VERSION.SDK_INT < 29 &&
            androidx.core.content.ContextCompat.checkSelfPermission(this, android.Manifest.permission.WRITE_EXTERNAL_STORAGE) != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            backupPermission.launch(android.Manifest.permission.WRITE_EXTERNAL_STORAGE)
            return
        }
        runLibraryBackup("Saving library backup to Downloads…") {
            "Backup saved to Downloads/" + LibraryBackup.save(this@MainActivity, rootDir)
        }
    }

    private fun runLibraryBackup(message: String, operation: () -> String) {
        if (libraryBusy) return
        setLibraryBusy(message)
        lifecycleScope.launch {
            val result = try {
                withContext(Dispatchers.IO) { runCatching { operation() } }
            } finally { setLibraryBusy(null) }
            result.onSuccess {
                refreshLibrary()
                AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys()).setTitle("PocketHLE-Reborn backup").setMessage(it)
                    .setPositiveButton(android.R.string.ok, null).show()
            }.onFailure {
                AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys()).setTitle("Backup/restore failed").setMessage(it.message ?: "Unknown error")
                    .setPositiveButton(android.R.string.ok, null).show()
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setMenuContent(R.layout.activity_main)
        libraryQuery = savedInstanceState?.getString("library_query").orEmpty()
        setSupportActionBar(findViewById<Toolbar>(R.id.toolbar))

        rootDir = LibraryPaths.root(this)
        savedInstanceState?.getString("first_import_queue")?.let { raw ->
            runCatching { JSONArray(raw) }.getOrNull()?.let { queue ->
                for (i in 0 until queue.length()) queue.optString(i).takeIf { it in listOf("gizmondo", "pocket_pc", "windows_ce") }?.let { firstImportQueue.addLast(it) }
            }
        }
        restoredFirstImport = savedInstanceState?.getString("first_import_draft")?.let { runCatching { JSONObject(it) }.getOrNull() }
        savedInstanceState?.getString("import_options_queue")?.let { raw ->
            runCatching { JSONArray(raw) }.getOrNull()?.let { queue ->
                for (i in 0 until queue.length()) queue.optJSONObject(i)?.let { importOptionsQueue.addLast(it) }
            }
        }
        waitingForImportSettings = savedInstanceState?.getBoolean("waiting_import_settings", false) ?: false
        pendingDataGameId = savedInstanceState?.getString("add_data_game_id")
        addDataModel = androidx.lifecycle.ViewModelProvider(this)[AddDataModel::class.java]
        emptyState = findViewById(R.id.empty_state)
        recycler = findViewById(R.id.recycler)
        adapter = GameAdapter(
            onRun = { entry -> launchGame(entry) },
            onShaders = { entry ->
                startActivity(Intent(this, ShadersActivity::class.java)
                    .putExtra(GameSettingsActivity.EXTRA_GAME_ID, entry.id)
                    .putExtra(GameSettingsActivity.EXTRA_GAME_NAME, entry.displayName))
            },
            onSettings = { entry ->
                startActivity(
                    Intent(this, GameSettingsActivity::class.java)
                        .putExtra(GameSettingsActivity.EXTRA_GAME_ID, entry.id)
                        .putExtra(GameSettingsActivity.EXTRA_GAME_NAME, entry.displayName),
                )
            },
            onAddData = { entry -> pickData(entry) },
            onSwitchExecutable = ::switchLaunchExecutable,
            onRemove = { entry -> confirmRemove(entry) },
            onRename = { entry -> renameGame(entry) },
            onInformation = { entry -> showInformation(entry) },
            libraryRoot = rootDir,
        )
        recycler.layoutManager = GridLayoutManager(this, gridSpanCount())
        recycler.adapter = adapter
        addDataModel.step.observe(this) { showDataStep(it) }
        gizmondoTab = savedInstanceState?.getBoolean("gizmondo_tab", true) ?: true
        ceTab = savedInstanceState?.getBoolean("ce_tab", false) ?: false
        val tabs = findViewById<com.google.android.material.tabs.TabLayout>(R.id.platform_tabs)
        val selectedTab = LibraryTab.selected(gizmondoTab, ceTab)
        for (page in LibraryTab.entries) {
            tabs.addTab(tabs.newTab().setText(page.label), page == selectedTab)
        }
        tabs.addOnTabSelectedListener(object : com.google.android.material.tabs.TabLayout.OnTabSelectedListener {
            override fun onTabSelected(tab: com.google.android.material.tabs.TabLayout.Tab) {
                val page = LibraryTab.entries[tab.position]
                gizmondoTab = page == LibraryTab.Gizmondo
                ceTab = page == LibraryTab.WindowsCe
                showLibraryTab()
            }
            override fun onTabUnselected(tab: com.google.android.material.tabs.TabLayout.Tab) {}
            override fun onTabReselected(tab: com.google.android.material.tabs.TabLayout.Tab) {}
        })

        findViewById<FloatingActionButton>(R.id.fab_import).setOnClickListener {
            if (!libraryBusy && !firstImportActive) importGame.launch(arrayOf("application/vnd.ms-cab-compressed", "application/x-rar-compressed", "application/zip", "application/octet-stream", "*/*"))
        }
        lifecycleScope.launch {
            pendingReleaseUpdate = withContext(Dispatchers.IO) {
                ReleaseUpdates.check(BuildConfig.UPDATE_VERSION)
            }
            showReleaseUpdate()
        }
    }

    private fun switchLaunchExecutable(entry: GameEntry) {
        if (libraryBusy) return
        lifecycleScope.launch {
            val response = withContext(Dispatchers.IO) {
                runCatching { JSONObject(NativeBridge.launchExecutables(rootDir, entry.id, null)) }
            }
            val body = response.getOrNull()
            val entries = body?.optJSONArray("executables")
            if (entries == null || entries.length() == 0) {
                AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys())
                    .setTitle("Switch Launch Executable")
                    .setMessage(body?.optString("error", "No launchable executables found.")
                        ?: response.exceptionOrNull()?.localizedMessage
                        ?: "Could not list executables.")
                    .setPositiveButton(android.R.string.ok, null)
                    .show()
                return@launch
            }
            val paths = Array(entries.length()) { entries.getString(it) }
            showExecutablePicker("Switch Launch Executable", paths.toList()) { index ->
                    lifecycleScope.launch {
                        val result = withContext(Dispatchers.IO) {
                            runCatching {
                                val saved = JSONObject(NativeBridge.launchExecutables(rootDir, entry.id, paths[index]))
                                if (!saved.optBoolean("ok")) error(saved.optString("error"))
                                saved
                            }
                        }
                        result.onSuccess { saved ->
                            refreshLibrary()
                            saved.optJSONObject("launch_options")?.let {
                                importOptionsQueue.addLast(it)
                                showNextImportOptions()
                            }
                        }.onFailure { error ->
                            AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys())
                                .setTitle("Could not switch executable")
                                .setMessage(error.localizedMessage)
                                .setPositiveButton(android.R.string.ok, null)
                                .show()
                        }
                    }
                }

        }
    }

    override fun onResume() {
        super.onResume()
        if (!libraryBusy) refreshLibrary()
        showNextImportOptions()
        showReleaseUpdate()
    }

    private fun showReleaseUpdate() {
        val update = pendingReleaseUpdate ?: return
        if (ReleaseUpdates.announced || libraryBusy || firstImportActive || importOptionsDialog != null || importOptionsQueue.isNotEmpty() || dataDialog?.isShowing == true || isFinishing || isDestroyed ||
            !lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.RESUMED)) return
        ReleaseUpdates.announced = true
        pendingReleaseUpdate = null
        Snackbar.make(recycler, "PocketHLE-Reborn ${update.version} is available", Snackbar.LENGTH_INDEFINITE)
            .setAction("Download") {
                runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(update.url))) }
                    .onFailure { android.widget.Toast.makeText(this, "No browser available", android.widget.Toast.LENGTH_LONG).show() }
            }.show()
    }

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menuInflater.inflate(R.menu.main_menu, menu)
        val item = menu.findItem(R.id.action_search)
        searchItem = item
        val search = item.actionView as SearchView
        search.queryHint = getString(R.string.search_games)
        val restored = libraryQuery
        if (restored.isNotEmpty()) {
            item.expandActionView()
            search.setQuery(restored, false)
            search.clearFocus()
        }
        search.setOnQueryTextListener(object : SearchView.OnQueryTextListener {
            override fun onQueryTextSubmit(query: String): Boolean {
                search.clearFocus()
                return true
            }

            override fun onQueryTextChange(text: String): Boolean {
                if (text != libraryQuery) {
                    libraryQuery = text
                    showLibraryTab()
                    recycler.scrollToPosition(0)
                }
                return true
            }
        })
        return true
    }

    private val triggers = ToolbarTriggers()
    override fun menuHint(): String {
        val common = "L/R Tabs   ZL/ZR Toolbar"
        if (currentFocus in toolbarActions()) return "$common   {South} Open   {North} Content"
        val back = if (searchItem?.isActionViewExpanded == true) "Close search" else "Back"
        val items = when {
            recycler.isShown -> "D-pad / stick Move   {South} Play   {East} Options"
            libraryQuery.isBlank() -> "{South} Import"
            else -> ""
        }
        return "$items   {West} Search   {North} $back   $common"
    }

    private var toolbarOrigin = RecyclerView.NO_POSITION

    private fun focusContent() {
        val card = recycler.focusedChild ?: recycler.layoutManager?.findViewByPosition(toolbarOrigin)
            ?: recycler.getChildAt(0)
        toolbarOrigin = RecyclerView.NO_POSITION
        if (!recycler.isShown || card?.requestFocusFromTouch() != true) {
            emptyState.isFocusable = true
            emptyState.requestFocusFromTouch()
        }
    }

    override fun moveMenu(direction: Int) {
        if (currentFocus in toolbarActions() || libraryBusy || firstImportActive) return
        val child = recycler.focusedChild ?: return focusContent()
        val current = recycler.getChildAdapterPosition(child)
        val layout = recycler.layoutManager as? GridLayoutManager ?: return
        val target = gridStep(current, layout.itemCount, layout.spanCount, direction) ?: return
        val card = layout.findViewByPosition(target)
        if (card != null) card.requestFocusFromTouch() else {
            recycler.scrollToPosition(target)
            recycler.postOnAnimation {
                if (currentFocus !in toolbarActions() && !libraryBusy && hasWindowFocus())
                    layout.findViewByPosition(target)?.requestFocusFromTouch()
            }
        }
    }

    private fun toolbarActions(): List<View> {
        val toolbar = findViewById<Toolbar>(R.id.toolbar)
        return (toolbar.getFocusables(View.FOCUS_FORWARD) + findViewById<View>(R.id.fab_import))
            .filter { it.isShown && it.isEnabled && it.isClickable && it.isFocusable && it !is android.widget.EditText }
    }

    private fun stepToolbar(forward: Boolean) {
        if (libraryBusy || firstImportActive) return
        val items = toolbarActions()
        if (items.isEmpty()) return
        val current = items.indexOf(currentFocus)
        if (current < 0) {
            toolbarOrigin = recycler.focusedChild?.let(recycler::getChildAdapterPosition)
                ?: RecyclerView.NO_POSITION
        }
        val index = if (forward) (current + 1) % items.size else if (current <= 0) items.lastIndex else current - 1
        items[index].requestFocusFromTouch()
        showMenuHint()
    }

    override fun menuAction(code: Int) {
        val inToolbar = currentFocus in toolbarActions()
        when {
            code == KeyEvent.KEYCODE_BUTTON_Y -> when (libraryBack(inToolbar, searchItem?.isActionViewExpanded == true)) {
                LibraryBack.CONTENT -> focusContent()
                LibraryBack.CLOSE_SEARCH -> searchItem?.collapseActionView()
                LibraryBack.SYSTEM -> super.menuAction(code)
            }
            code == KeyEvent.KEYCODE_BUTTON_A && !inToolbar && recycler.isShown -> {
                val child = recycler.focusedChild
                if (child == null) focusContent()
                else if (child != currentFocus) child.requestFocusFromTouch()
                else child.performClick()
            }
            code == KeyEvent.KEYCODE_BUTTON_A && !inToolbar && emptyState.isShown && libraryQuery.isBlank() ->
                findViewById<View>(R.id.fab_import).performClick()
            code == KeyEvent.KEYCODE_BUTTON_B && !inToolbar -> {
                val child = recycler.focusedChild ?: return
                (recycler.getChildViewHolder(child) as? GameAdapter.ViewHolder)?.controllerOptions()
            }
            code == KeyEvent.KEYCODE_BUTTON_X && !inToolbar && !libraryBusy && !firstImportActive -> {
                searchItem?.expandActionView()
                searchItem?.actionView?.requestFocus()
            }
            else -> super.menuAction(code)
        }
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        when (event.keyCode) {
            KeyEvent.KEYCODE_BUTTON_L1, KeyEvent.KEYCODE_BUTTON_R1 -> {
                if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0 && !libraryBusy && !firstImportActive) {
                    val tabs = findViewById<com.google.android.material.tabs.TabLayout>(R.id.platform_tabs)
                    val delta = if (event.keyCode == KeyEvent.KEYCODE_BUTTON_R1) 1 else -1
                    if (tabs.tabCount > 0) tabs.getTabAt((tabs.selectedTabPosition + delta + tabs.tabCount) % tabs.tabCount)?.select()
                    showMenuHint()
                }
                return true
            }
            KeyEvent.KEYCODE_BUTTON_L2, KeyEvent.KEYCODE_BUTTON_R2 -> {
                triggers.key(event, ::stepToolbar)
                return true
            }
        }
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(event: MotionEvent): Boolean {
        triggers.motion(event, ::stepToolbar)
        return super.dispatchGenericMotionEvent(event)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus) triggers.clear()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        val item = searchItem
        val search = item?.actionView as? SearchView
        if (item != null && search != null && !libraryBusy && !firstImportActive) {
            if (keyCode == KeyEvent.KEYCODE_ESCAPE && item.isActionViewExpanded) {
                return item.collapseActionView()
            }
            if (!search.hasFocus() && event.isPrintingKey && !event.isCtrlPressed &&
                !event.isAltPressed && !event.isMetaPressed && event.unicodeChar > 0) {
                if (item.isActionViewExpanded || item.expandActionView()) {
                    search.requestFocus()
                    search.setQuery(libraryQuery + String(Character.toChars(event.unicodeChar)), false)
                    return true
                }
            }
        }
        return super.onKeyDown(keyCode, event)
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean {
        if (libraryBusy || firstImportActive) return true
        return when (item.itemId) {
            R.id.action_backup -> { saveLibraryBackup(); true }
            R.id.action_restore -> { restoreBackup.launch(arrayOf("application/zip", "application/octet-stream", "*/*")); true }
            R.id.action_settings -> {
                startActivity(Intent(this, SettingsActivity::class.java))
                true
            }
            R.id.action_about -> {
                AlertDialog.Builder(this).setOnKeyListener(DialogMenuKeys())
                    .setTitle(R.string.about_title)
                    .setMessage(NativeBridge.banner())
                    .setPositiveButton(android.R.string.ok, null)
                    .show().also { dialog ->
                        dialog.findViewById<TextView>(android.R.id.message)?.apply {
                            Linkify.addLinks(this, Linkify.WEB_URLS)
                            movementMethod = LinkMovementMethod.getInstance()
                        }
                    }
                true
            }
            else -> super.onOptionsItemSelected(item)
        }
    }

    /** Roughly 110dp-wide tiles, like a game launcher grid; at least 2 columns. */
    private fun gridSpanCount(): Int {
        val widthDp = resources.configuration.screenWidthDp
        return (widthDp / 164).coerceAtLeast(2)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putString("first_import_queue", JSONArray(firstImportQueue.toList()).toString())
        outState.putString("first_import_draft", (firstImportDialog?.snapshot() ?: restoredFirstImport)?.toString())
        outState.putString("import_options_queue", JSONArray(importOptionsQueue.toList()).toString())
        outState.putBoolean("waiting_import_settings", waitingForImportSettings)
        outState.putString("add_data_game_id", pendingDataGameId)
        outState.putString("library_query", libraryQuery)
        outState.putBoolean("ce_tab", ceTab)
        outState.putBoolean("gizmondo_tab", gizmondoTab)
        super.onSaveInstanceState(outState)
    }

    private fun showInformation(entry: GameEntry) {
        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { JSONObject(NativeBridge.analyzeGame(rootDir, entry.id)) }
            }
            val metadata = result.getOrNull()
            if (metadata == null || !metadata.optBoolean("ok", true)) {
                Snackbar.make(recycler, metadata?.optString("error") ?: "Could not read game information", Snackbar.LENGTH_LONG).show()
            } else GameInformation.show(this@MainActivity, entry.displayName, metadata)
        }
    }

    private fun renameGame(entry: GameEntry) {
        editGameName(entry.id, entry.displayName, "Rename application")
    }

    private fun editGameName(id: String, detectedName: String, title: String, afterClose: ((String) -> Unit)? = null) {
        var savedName = detectedName
        val input = android.widget.EditText(this).apply { setText(detectedName); selectAll(); isSingleLine = true }
        val dialog = AlertDialog.Builder(this).setOnKeyListener(DialogMenuKeys()).setTitle(title).setView(input)
            .setNegativeButton(android.R.string.cancel,null).setPositiveButton("Save",null).create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val name = input.text.toString().trim()
                if (name.isBlank()) {
                    input.error = "Enter a name"
                    return@setOnClickListener
                }
                if (name == detectedName) {
                    dialog.dismiss()
                    return@setOnClickListener
                }
                val result = runCatching { JSONObject(NativeBridge.renameGame(rootDir, id, name)) }.getOrNull()
                if (result?.optBoolean("ok", false) == true) {
                    savedName = name
                    dialog.dismiss()
                    refreshLibrary()
                } else {
                    input.error = result?.optString("error") ?: "Could not save the name"
                }
            }
        }
        dialog.setOnDismissListener {
            nameDialog = null
            afterClose?.invoke(savedName)
        }
        nameDialog = dialog
        dialog.show()
    }

    private var profilesChecked = false

    private fun refreshLibrary() {
        // Coalesce refreshes, never re-open the entire catalogue once per card.
        // Resuming still reloads saved settings, while tabs only filter memory.
        if (libraryLoad?.isActive == true) { refreshPending = true; return }
        libraryLoad = lifecycleScope.launch {
            if (!profilesChecked) {
                val warning = withContext(Dispatchers.IO) {
                    runCatching {
                        val result = JSONObject(NativeBridge.hardwareProfiles(rootDir, "initialize"))
                        result.optString("error").ifBlank { result.optString("warnings") }
                    }.getOrElse { it.localizedMessage ?: "Unable to initialize hardware profiles." }
                }
                profilesChecked = true
                if (warning.isNotBlank()) {
                    Snackbar.make(recycler, "Check hardware profiles", Snackbar.LENGTH_LONG)
                        .setAction("Details") {
                            AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys())
                                .setTitle("Hardware profiles").setMessage(warning)
                                .setPositiveButton(android.R.string.ok, null).show()
                        }.show()
                }
            }
            do {
                refreshPending = false
                val result = withContext(Dispatchers.IO) {
                    runCatching {
                        val raw = NativeBridge.listGames(rootDir)
                        if (raw.trimStart().startsWith("{")) {
                            val error = JSONObject(raw)
                            throw IllegalStateException(error.optString("error", "Invalid library response"))
                        }
                        GameEntry.listFromJson(raw)
                    }
                }
                result.onSuccess { games -> libraryGames = games; showLibraryTab() }
                    .onFailure { error ->
                        Snackbar.make(recycler, getString(R.string.error_listing_games, error.message ?: "Unknown error"), Snackbar.LENGTH_LONG).show()
                    }
            } while (refreshPending && !libraryBusy)
        }
    }

    private fun showLibraryTab() {
        val visible = libraryGames.libraryResults(ceTab, gizmondoTab, libraryQuery)
        emptyState.setText(if (libraryQuery.isBlank()) R.string.empty_library else R.string.no_matching_games)
        adapter.submit(visible)
        toolbarOrigin = RecyclerView.NO_POSITION
        recycler.visibility = if (visible.isEmpty()) View.GONE else View.VISIBLE
        emptyState.visibility = if (visible.isEmpty()) View.VISIBLE else View.GONE
        refreshMenuHint()
    }

    private fun setLibraryBusy(message: String?) {
        libraryBusy = message != null
        busyDialog?.dismiss()
        busyDialog = if (message == null) null else AlertDialog.Builder(this).setOnKeyListener(DialogMenuKeys())
            .setTitle("Please wait")
            .setMessage(message)
            .setCancelable(false)
            .create().also { it.setCanceledOnTouchOutside(false); it.show() }
        if (!libraryBusy) showReleaseUpdate()
    }

    override fun onDestroy() {
        firstImportDialog?.dispose()
        firstImportDialog = null
        importOptionsDialog?.setOnDismissListener(null)
        importOptionsDialog?.dismiss()
        importOptionsDialog = null
        nameDialog?.setOnDismissListener(null)
        nameDialog?.dismiss()
        nameDialog = null
        dataDialog?.dismiss()
        dataDialog = null
        busyDialog?.dismiss()
        busyDialog = null
        pendingImportToken?.let { NativeBridge.cancelPreparedImport(rootDir, it) }
        pendingImportToken = null
        super.onDestroy()
    }

    @Volatile private var pendingImportToken: Long? = null

    private fun showImportError(message:String) {
        if(isFinishing || isDestroyed)return
        AlertDialog.Builder(this).setOnKeyListener(DialogMenuKeys()).setTitle("Import failed")
            .setMessage(message).setPositiveButton(android.R.string.ok,null).show()
    }

    private fun handleImport(uri: Uri) {
        if (libraryBusy || confirmingImportNames) return
        setLibraryBusy("Importing applications…")
        val snack = Snackbar.make(recycler, R.string.import_in_progress, Snackbar.LENGTH_INDEFINITE)
        snack.show()
        lifecycleScope.launch {
            val result = try {
                withContext(Dispatchers.IO) {
                    runCatching {
                        val raw = LibraryPaths.withCachedImport(
                            cacheDir,
                            queryDisplayName(uri) ?: "import.cab",
                            open = { contentResolver.openInputStream(uri) ?: error("Cannot open document") },
                        ) { file -> NativeBridge.prepareImport(rootDir, file.absolutePath) }
                        val obj = JSONObject(raw)
                        if (!obj.optBoolean("ok", false)) error(obj.optString("error"))
                        val token = obj.getString("token").toLong()
                        pendingImportToken = token
                        if (isDestroyed || isFinishing) {
                            NativeBridge.cancelPreparedImport(rootDir, token)
                            pendingImportToken = null
                            error("Import cancelled")
                        }
                        raw
                    }
                }
            } finally {
                setLibraryBusy(null)
                snack.dismiss()
            }

            result.fold(
                onSuccess = { raw ->
                    showPreparedImport(raw)
                },
                onFailure = { err ->
                    showImportError(err.message ?: "Unknown error")
                },
            )
        }
    }

    /** Import and later switching use the same filtered, controller-aware picker. */
    private fun showExecutablePicker(
        title: CharSequence,
        paths: List<String>,
        cancelLabel: String = "Cancel",
        recommended: Int? = null,
        onCancel: () -> Unit = {},
        choose: (Int) -> Unit,
    ) {
        val dialog = AddDataDialog(this, ::handleHostKeyEvent)
        dialog.setTitle(title)
        dialog.setCanceledOnTouchOutside(false)
        if (recommended != null && recommended in paths.indices) {
            dialog.setChoices(listOf("Windows CE desktop (Windows/explorer.exe)", "Choose another executable…")) { index ->
                dialog.dismiss()
                if (index == 0) choose(recommended)
                else showExecutablePicker(title, paths, cancelLabel, onCancel = onCancel, choose = choose)
            }
        } else {
            val labels = paths.map { it.removePrefix("extracted/").removePrefix("saves/fs/") }
            dialog.setChoices(labels, searchable = true) { index -> dialog.dismiss(); choose(index) }
        }
        dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, cancelLabel) { _, _ -> dialog.cancel() }
        dialog.setOnCancelListener { onCancel() }
        dialog.show()
    }

    private fun showPreparedImport(raw: String) {
        val obj = JSONObject(raw)
        val token = obj.getString("token").toLong()
        // The native library owns ordering, including re-evaluation after a choice.
        val review = obj.optJSONObject("review") ?: JSONObject()
        when (review.optString("step")) {
            "cabinet" -> reviewCabinet(token, obj)
            "platform" -> reviewPlatform(token, review)
            "ce_profile" -> reviewCeProfile(token, review, obj)
            "executable" -> reviewExecutable(token, obj)
            "update" -> reviewUpdate(token, obj)
            "ready" -> commitPreparedImport(token, false, obj.optBoolean("gizmondo_shell"))
            else -> {
                NativeBridge.cancelPreparedImport(rootDir, token)
                pendingImportToken = null
                setLibraryBusy(null)
                showImportError("Unsupported import step")
            }
        }
    }

    private fun reviewCabinet(token: Long, obj: JSONObject) {
        val cabinets = obj.getJSONArray("cabinet_choices")
        setLibraryBusy("Waiting for cabinet selection…")
        busyDialog?.dismiss()
        busyDialog = null
        val labels = (0 until cabinets.length()).map {
            val c = cabinets.getJSONObject(it)
            "${c.getString("name")} — ${c.getString("architecture") }"
        }.toTypedArray()
        AlertDialog.Builder(this).setTitle("Choose installer cabinet")
            .setCancelable(false)
            .setItems(labels) { _, which ->
                setLibraryBusy("Preparing selected cabinet…")
                lifecycleScope.launch {
                    val result = withContext(Dispatchers.IO) {
                        runCatching {
                            val next = NativeBridge.choosePreparedImportCabinet(rootDir, token, cabinets.getJSONObject(which).getInt("index"))
                            val response = JSONObject(next)
                            if (!response.optBoolean("ok", false)) error(response.optString("error"))
                            next
                        }
                    }
                    setLibraryBusy(null)
                    result.onSuccess { showPreparedImport(it) }.onFailure { error ->
                        NativeBridge.cancelPreparedImport(rootDir, token)
                        pendingImportToken = null
                        showImportError(error.message ?: "Unknown error")
                    }
                }
            }
            .setNegativeButton("Cancel import") { _, _ ->
                NativeBridge.cancelPreparedImport(rootDir, token)
                pendingImportToken = null
                setLibraryBusy(null)
            }.showDecision()
    }

    private fun reviewPlatform(token: Long, game: JSONObject) {
        setLibraryBusy("Waiting for platform selection…")
        busyDialog?.dismiss()
        busyDialog = null
        fun choose(platform: Int) {
            runCatching {
                val next = NativeBridge.choosePreparedImportPlatform(rootDir, token, game.getString("id"), platform)
                val result = JSONObject(next)
                if (!result.optBoolean("ok", false)) error(result.optString("error"))
                next
            }.onSuccess { showPreparedImport(it) }.onFailure { error ->
                NativeBridge.cancelPreparedImport(rootDir, token)
                pendingImportToken = null
                setLibraryBusy(null)
                showImportError(error.message ?: "Unknown error")
            }
        }
        val dialog = AddDataDialog(this, ::handleHostKeyEvent)
        dialog.setTitle("Choose platform for ${game.getString("name")}")
        dialog.setCanceledOnTouchOutside(false)
        dialog.setChoices(listOf("Gizmondo", "PocketPC/WinMobile", "Windows CE")) { index -> dialog.dismiss(); choose(index) }
        dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel import") { _, _ -> dialog.cancel() }
        dialog.setOnCancelListener {
            NativeBridge.cancelPreparedImport(rootDir, token)
            pendingImportToken = null
            setLibraryBusy(null)
        }
        dialog.show()
    }

    private fun reviewCeProfile(token: Long, game: JSONObject, obj: JSONObject) {
        val profiles = obj.getJSONArray("ce_profiles")
        busyDialog?.dismiss(); busyDialog = null
        val dialog = AddDataDialog(this, ::handleHostKeyEvent)
        dialog.setTitle("Choose Windows CE profile")
        dialog.setCanceledOnTouchOutside(false)
        dialog.setChoices((0 until profiles.length()).map { profiles.getJSONObject(it).getString("label") }) { index ->
            dialog.dismiss()
            runCatching {
                val next = NativeBridge.choosePreparedImportCeProfile(rootDir, token, game.getString("id"), profiles.getJSONObject(index).getString("value"))
                val result = JSONObject(next)
                if (!result.optBoolean("ok", false)) error(result.optString("error"))
                next
            }.onSuccess { showPreparedImport(it) }.onFailure { error ->
                NativeBridge.cancelPreparedImport(rootDir, token)
                pendingImportToken = null
                setLibraryBusy(null)
                showImportError(error.message ?: "Cannot select CE profile")
            }
        }
        dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel import") { _, _ -> dialog.cancel() }
        dialog.setOnCancelListener {
            NativeBridge.cancelPreparedImport(rootDir, token)
            pendingImportToken = null
            setLibraryBusy(null)
        }
        dialog.show()
    }

    private fun reviewExecutable(token: Long, obj: JSONObject) {
        val game = obj.getJSONArray("executable_choices").getJSONObject(0)
        val executables = game.getJSONArray("executables")
        setLibraryBusy("Waiting for executable selection…")
        busyDialog?.dismiss()
        busyDialog = null
        val paths = (0 until executables.length()).map { executables.getString(it) }
        fun cancelImport() {
            NativeBridge.cancelPreparedImport(rootDir, token)
            pendingImportToken = null
            setLibraryBusy(null)
        }
        val title = "Choose executable for ${game.getString("display_name")}"
        val hint = "You can change this later in the game’s ⋯ menu → Switch Launch Executable."
        val heading = android.text.SpannableString("$title\n$hint").apply {
            setSpan(android.text.style.RelativeSizeSpan(0.75f), title.length + 1, length, 0)
        }
        val recommended = paths.indexOfFirst { it.replace('\\', '/').equals("extracted/Windows/explorer.exe", ignoreCase = true) }.takeIf { it >= 0 }
        showExecutablePicker(heading, paths, "Cancel import", recommended, ::cancelImport) { index ->
                runCatching {
                    val next = NativeBridge.choosePreparedImportExecutable(rootDir, token, game.getString("id"), index)
                    val response = JSONObject(next)
                    if (!response.optBoolean("ok", false)) error(response.optString("error"))
                    next
                }.onSuccess { showPreparedImport(it) }.onFailure { error ->
                    cancelImport()
                    showImportError(error.message ?: "Unknown error")
                }
            }
    }

    private fun reviewUpdate(token: Long, obj: JSONObject) {
        val updates = obj.getJSONArray("updates")
        val names = (0 until updates.length()).map { updates.getJSONObject(it).getString("display_name") }
        val newCount = obj.getInt("count") - updates.length()
        setLibraryBusy("Waiting for update confirmation…")
        busyDialog?.dismiss()
        busyDialog = null
        val message = "Already installed:\n" + names.joinToString("\n") +
            "\n\nReplace their files and keep saves, names and settings?" +
            if (newCount > 0) "\nAdditional applications to import: $newCount." else ""
        AlertDialog.Builder(this).setTitle("Update existing applications?")
            .setMessage(message).setCancelable(false)
            .setNegativeButton("Cancel import") { _, _ ->
                NativeBridge.cancelPreparedImport(rootDir, token)
                pendingImportToken = null
                setLibraryBusy(null)
            }
            .setPositiveButton("Update applications") { _, _ -> commitPreparedImport(token, true, obj.optBoolean("gizmondo_shell")) }
            .showDecision(AlertDialog.BUTTON_POSITIVE)
    }

    private fun commitPreparedImport(token: Long, allowUpdates: Boolean, gizmondoShell: Boolean) {
        setLibraryBusy(when {
            gizmondoShell -> "Importing a Gizmondo GTShell profile…"
            allowUpdates -> "Updating application files…"
            else -> "Importing applications…"
        })
        lifecycleScope.launch {
            val result = try {
                withContext(Dispatchers.IO) {
                    runCatching { NativeBridge.commitPreparedImport(rootDir, token, allowUpdates) }
                }
            } finally {
                NativeBridge.cancelPreparedImport(rootDir, token)
                pendingImportToken = null
                setLibraryBusy(null)
            }
            result.fold(onSuccess = { raw ->
                handleImportResult(raw, allowUpdates)
                refreshLibrary()
            }, onFailure = { err ->
                Snackbar.make(recycler, getString(R.string.import_failed, err.message ?: "unknown"), Snackbar.LENGTH_LONG).show()
            })
        }
    }

    private fun enqueueImportOptions(entries: List<JSONObject>) {
        entries.forEach { entry ->
            entry.optJSONArray("first_import_setup")?.let { platforms ->
                for (i in 0 until platforms.length()) {
                    val platform = platforms.optString(i)
                    if (platform in listOf("gizmondo", "pocket_pc", "windows_ce") && !firstImportQueue.contains(platform)) firstImportQueue.addLast(platform)
                }
            }
            entry.optJSONObject("launch_options")?.let { options ->
                if (importOptionsQueue.none { it.optString("id") == options.optString("id") }) {
                    importOptionsQueue.addLast(options.put("display_name", entry.optString("display_name")))
                }
            }
        }
        showNextImportOptions()
    }

    private fun showNextFirstImportSetup() {
        if (firstImportDialog != null || firstImportLoading || libraryBusy || waitingForImportSettings
            || isFinishing || isDestroyed || !lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.RESUMED)) return
        val platform = firstImportQueue.peekFirst() ?: return
        firstImportLoading = true
        lifecycleScope.launch {
            val read = withContext(Dispatchers.IO) { runCatching { JSONObject(NativeBridge.readConfig(rootDir)) } }
            firstImportLoading = false
            read.fold(onSuccess = { raw ->
                if (raw.has("error")) {
                    firstImportQueue.pollFirst()
                    Snackbar.make(recycler, raw.optString("error"), Snackbar.LENGTH_LONG).show()
                    showNextImportOptions()
                    return@fold
                }
                if (raw.optJSONObject("first_import_setup")?.optBoolean(platform, false) == true) {
                    firstImportQueue.pollFirst(); restoredFirstImport = null
                    showNextImportOptions(); return@fold
                }
                lateinit var setup: ImportSetupDialog
                setup = ImportSetupDialog(this@MainActivity, platform, LauncherConfig.fromJson(raw),
                    ::handleHostKeyEvent, restoredFirstImport?.takeIf { it.optString("platform") == platform }) { choices ->
                    lifecycleScope.launch {
                        val saved = withContext(Dispatchers.IO) {
                            runCatching {
                                val result = JSONObject(NativeBridge.finishImportSetup(rootDir, choices.toString()))
                                check(result.optBoolean("ok", false)) { result.optString("error", "Could not save settings") }
                            }
                        }
                        saved.fold(onSuccess = {
                            setup.dispose(); firstImportDialog = null
                            firstImportQueue.pollFirst(); restoredFirstImport = null
                            showNextImportOptions()
                        }, onFailure = { setup.failed(it.message ?: "Unknown error") })
                    }
                }
                restoredFirstImport = null
                firstImportDialog = setup
                setup.show()
            }, onFailure = {
                firstImportQueue.pollFirst()
                Snackbar.make(recycler, it.message ?: "Could not read setup settings", Snackbar.LENGTH_LONG).show()
                showNextImportOptions()
            })
        }
    }

    private fun showNextImportOptions() {
        if (confirmingImportNames) return
        if (firstImportActive) { showNextFirstImportSetup(); return }
        if (isFinishing || isDestroyed || libraryBusy || waitingForImportSettings ||
            importOptionsDialog != null || dataDialog?.isShowing == true) return
        val entry = importOptionsQueue.peekFirst() ?: return
        val id = entry.getString("id")
        val currentProcessor = entry.optString("pocketpc_profile", "unicorn")
        val currentProfile = entry.optString("current_profile")
        val currentScreen = entry.getString("current_screen")
        fun JSONObject.options(key: String): List<JSONObject> {
            val array = getJSONArray(key)
            return List(array.length()) { array.getJSONObject(it) }
        }
        val screens = entry.options("screens")
        val profiles = entry.options("profiles")
        // Keep the dynamic list out of saved instance state and resolve it again after process death.
        val processors = if (entry.optBoolean("supports_arm_profile")) {
            JSONObject(NativeBridge.hardwareProfiles(rootDir, "choices")).options("processor_profiles")
        } else emptyList()
        var processor = processors.firstOrNull { it.getString("id") == entry.optString("draft_processor", currentProcessor) }
            ?: processors.firstOrNull()
        var screen = screens.first { it.getString("id") == entry.optString("draft_screen", currentScreen) }
        var profile = entry.optString("draft_profile", currentProfile)
        val dialog = ControllerDialog(this, ::handleHostKeyEvent).apply {
            setTitle("Compatibility")
            setCanceledOnTouchOutside(false)
        }
        val content = android.widget.LinearLayout(this).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            val pad = (20 * resources.displayMetrics.density).toInt()
            setPadding(pad, pad, pad, pad)
        }
        dialog.setView(android.widget.ScrollView(this).apply { addView(content) })
        fun label(value: String) = TextView(this).apply { text = value; content.addView(this) }
        fun selector(title: String, items: () -> List<JSONObject>, select: (JSONObject) -> Unit): android.widget.Button {
            return android.widget.Button(this).apply {
                isAllCaps = false
                content.addView(this)
                setOnClickListener {
                    val list = items()
                    val picker = AddDataDialog(this@MainActivity, ::handleHostKeyEvent)
                    picker.setTitle(title)
                    val labels = list.map { it.getString("label") }
                    picker.setChoices(labels, initialSelection = labels.indexOf(text.toString())) { index ->
                        picker.dismiss()
                        select(list[index])
                        text = list[index].getString("label")
                    }
                    picker.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Cancel") { _, _ -> picker.cancel() }
                    picker.show()
                }
            }
        }
        label(entry.getString("display_name"))
        val driverControls = mutableListOf<View>()
        fun updateDriver() {
            val visible = processor?.getBoolean("allows_driver_choice") != false
            driverControls.forEach { it.visibility = if (visible) View.VISIBLE else View.GONE }
        }
        val processorButton = processor?.let { selected ->
            label("Processor profile")
            lateinit var description: TextView
            val button = selector("Processor profile", { processors }) {
                processor = it
                entry.put("draft_processor", it.getString("id"))
                description.text = it.getString("description")
                updateDriver()
            }
            button.text = selected.getString("label")
            description = label(selected.getString("description"))
            button
        }
        label(entry.getString("message"))
        label("Orientation")
        val orientation = android.widget.RadioGroup(this).apply {
            orientation = android.widget.RadioGroup.HORIZONTAL
            content.addView(this)
        }
        for (landscape in listOf(false, true)) {
            orientation.addView(android.widget.RadioButton(this).apply {
                this.id = View.generateViewId()
                text = if (landscape) "Landscape" else "Portrait"
                tag = landscape
                isChecked = landscape == screen.getBoolean("landscape")
            })
        }
        label("Resolution")
        val resolution = selector("Resolution", {
            screens.filter { it.getBoolean("landscape") == screen.getBoolean("landscape") }
        }) {
            screen = it
            entry.put("draft_screen", screen.getString("id"))
        }
        resolution.text = screen.getString("label")
        orientation.setOnCheckedChangeListener { group, checked ->
            if (group.findViewById<View>(checked)?.tag != screen.getBoolean("landscape")) {
                screen = screens.first { it.getString("id") == screen.getString("rotated") }
                entry.put("draft_screen", screen.getString("id"))
                resolution.text = screen.getString("label")
            }
        }
        if (profiles.isNotEmpty()) {
            driverControls += label("OpenGL ES profile")
            driverControls += selector("OpenGL ES profile", { profiles }) {
                profile = it.getString("id")
                entry.put("draft_profile", profile)
            }.apply { text = profiles.first { it.getString("id") == profile }.getString("label") }
            updateDriver()
        }

        fun openSettings() {
            waitingForImportSettings = true
            importSettings.launch(Intent(this, GameSettingsActivity::class.java)
                .putExtra(GameSettingsActivity.EXTRA_GAME_ID, id)
                .putExtra(GameSettingsActivity.EXTRA_GAME_NAME, entry.optString("display_name")))
        }

        fun applyChoice(settings: Boolean) {
            val selectedScreen = screen.getString("id")
            val selectedProcessor = processor?.getString("id") ?: currentProcessor
            val selectedDriver = profile
            if (selectedScreen == currentScreen && selectedDriver == currentProfile && selectedProcessor == currentProcessor) {
                if (settings) openSettings()
                dialog.dismiss()
                return
            }
            val confirm = dialog.getButton(android.content.DialogInterface.BUTTON_POSITIVE)
            val more = dialog.getButton(android.content.DialogInterface.BUTTON_NEGATIVE)
            dialog.setCancelable(false)
            dialog.controllerCancel = false
            confirm.isEnabled = false
            more.isEnabled = false
            lifecycleScope.launch {
                val result = withContext(Dispatchers.IO) {
                    runCatching {
                        val config = JSONObject(NativeBridge.readGameSettings(rootDir, id))
                        check(!config.has("error")) { config.optString("error") }
                        config.put("screen", selectedScreen)
                        if (processors.isNotEmpty()) config.put("pocketpc_profile", selectedProcessor)
                        if (profiles.isNotEmpty()) config.put("gpu_compatibility_profile", selectedDriver)
                        val saved = JSONObject(NativeBridge.writeGameSettings(rootDir, id, config.toString()))
                        check(saved.optBoolean("ok")) { saved.optString("error") }
                    }
                }
                result.onSuccess {
                    refreshLibrary()
                    if (settings) openSettings()
                    dialog.dismiss()
                }.onFailure { error ->
                    dialog.setCancelable(true)
                    dialog.controllerCancel = true
                    confirm.isEnabled = true
                    more.isEnabled = true
                    AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys())
                        .setTitle("Could not save compatibility settings")
                        .setMessage(error.localizedMessage)
                        .setPositiveButton(android.R.string.ok, null)
                        .show()
                }
            }
        }

        dialog.setButton(android.content.DialogInterface.BUTTON_POSITIVE, "Confirm") { _, _ -> }
        dialog.setButton(android.content.DialogInterface.BUTTON_NEGATIVE, "Save and open game settings") { _, _ -> }
        importOptionsDialog = dialog
        dialog.setOnDismissListener {
            importOptionsQueue.pollFirst()
            importOptionsDialog = null
            recycler.post { showNextImportOptions() }
        }
        dialog.show()
        dialog.getButton(android.content.DialogInterface.BUTTON_POSITIVE).setOnClickListener { applyChoice(false) }
        dialog.getButton(android.content.DialogInterface.BUTTON_NEGATIVE).setOnClickListener { applyChoice(true) }
        (processorButton ?: orientation.findViewById<View>(orientation.checkedRadioButtonId))?.requestFocus()
    }

    private fun confirmImportedNames(entries: List<JSONObject>, afterClose: () -> Unit) {
        val remaining = entries.iterator()
        confirmingImportNames = true
        fun showNext() {
            if (isFinishing || isDestroyed) return
            if (!remaining.hasNext()) {
                confirmingImportNames = false
                afterClose()
                return
            }
            val entry = remaining.next()
            val id = entry.getString("id")
            val name = entry.optString("display_name", id)
            editGameName(id, name, "Confirm application name") { selectedName ->
                entry.put("display_name", selectedName)
                recycler.post { showNext() }
            }
        }
        showNext()
    }

    private fun handleImportResult(raw: String, updated: Boolean) {
        try {
            if (raw.trimStart().startsWith("[")) {
                val entries = GameEntry.listFromJson(raw)
                val imported = JSONArray(raw)
                val names = (0 until imported.length()).map { imported.getJSONObject(it) }
                confirmImportedNames(names) { enqueueImportOptions(names) }
                searchItem?.collapseActionView()
                ceTab = entries.firstOrNull()?.isWindowsCe ?: false
                gizmondoTab = entries.firstOrNull()?.isGizmondo ?: true
                findViewById<com.google.android.material.tabs.TabLayout>(R.id.platform_tabs)
                    .getTabAt(LibraryTab.selected(gizmondoTab, ceTab).ordinal)?.select()
                val message = when {
                    entries.any { it.isGizmondoShell } -> "Gizmondo GTShell profile imported."
                    !updated -> "Imported ${entries.size} applications."
                    else -> "Imported or updated ${entries.size} applications. Saves and settings kept."
                }
                Snackbar.make(recycler, message, Snackbar.LENGTH_LONG).show()
                return
            }
            val obj = JSONObject(raw)
            if (!obj.optBoolean("ok", true)) {
                showImportError(obj.optString("error"))
                return
            }
            val name = obj.optString("display_name", obj.optString("id", "?"))
            val id = obj.getString("id")
            val imported = listOf(obj)
            if (!updated && NativeBridge.isDemoCard(rootDir, id)) {
                AlertDialog.Builder(this).setTitle("Import demo card")
                    .setMessage("Keep the original launcher or create a separate directory and library entry for each game?")
                    .setCancelable(false)
                    .setNegativeButton("Keep launcher") { _, _ -> confirmImportedNames(imported) { enqueueImportOptions(imported) } }
                    .setPositiveButton("Separate games") { _,_ ->
                        setLibraryBusy("Separating demo card games…")
                        lifecycleScope.launch {
                            val split = try {
                                withContext(Dispatchers.IO) {
                                    runCatching {
                                        val rawSplit = NativeBridge.splitDemoCard(rootDir, id)
                                        if (!rawSplit.trimStart().startsWith("[")) {
                                            error(JSONObject(rawSplit).optString("error", "Could not split card"))
                                        }
                                        val games = JSONArray(rawSplit)
                                        (0 until games.length()).map { games.getJSONObject(it) }
                                    }
                                }
                            } finally {
                                setLibraryBusy(null)
                            }
                            split.fold(onSuccess={ entries ->
                                refreshLibrary()
                                confirmImportedNames(entries) { enqueueImportOptions(imported) }
                                Snackbar.make(recycler, "Imported ${entries.size} separate games.", Snackbar.LENGTH_LONG).show()
                            },onFailure={ e ->
                                confirmImportedNames(imported) { enqueueImportOptions(imported) }
                                Snackbar.make(recycler,"Could not split card: ${e.message}",Snackbar.LENGTH_LONG).show()
                            })
                        }
                    }.showDecision(AlertDialog.BUTTON_POSITIVE)
            } else confirmImportedNames(imported) { enqueueImportOptions(imported) }
            Snackbar.make(
                recycler,
                if (updated) "Updated $name; saves and settings kept." else getString(R.string.import_success, name),
                Snackbar.LENGTH_SHORT,
            ).show()
        } catch (e: Exception) {
            Snackbar.make(recycler, raw, Snackbar.LENGTH_LONG).show()
        }
    }

    private fun queryDisplayName(uri: Uri): String? {
        return contentResolver.query(uri, null, null, null, null)?.use { c ->
            val ix = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (ix >= 0 && c.moveToFirst()) c.getString(ix) else null
        }
    }

    private fun confirmRemove(entry: GameEntry) {
        AlertDialog.Builder(this)
            .setTitle(R.string.remove_title)
            .setMessage(getString(R.string.remove_message, entry.displayName))
            .setPositiveButton(R.string.remove) { _, _ ->
                setLibraryBusy(getString(R.string.removing_application))
                lifecycleScope.launch {
                    val result = try {
                        withContext(Dispatchers.IO) {
                            runCatching {
                                val response = JSONObject(NativeBridge.removeGame(rootDir, entry.id))
                                check(response.optBoolean("ok")) {
                                    response.optString("error", getString(R.string.remove_failed))
                                }
                            }
                        }
                    } finally {
                        setLibraryBusy(null)
                    }
                    result.fold(onSuccess = {
                        refreshLibrary()
                        Snackbar.make(
                            recycler,
                            getString(R.string.removed_application, entry.displayName),
                            Snackbar.LENGTH_SHORT,
                        ).show()
                    }, onFailure = { error ->
                        Snackbar.make(
                            recycler,
                            error.message ?: getString(R.string.remove_failed),
                            Snackbar.LENGTH_LONG,
                        ).show()
                    })
                }
            }
            .setNegativeButton(android.R.string.cancel, null)
            .showDecision(AlertDialog.BUTTON_POSITIVE)
    }

    private var launchPending = false

    private var gtshellDocumentCallback: ((Uri?) -> Unit)? = null
    private val gtshellDocument = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val callback = gtshellDocumentCallback
        gtshellDocumentCallback = null
        callback?.invoke(uri)
    }

    private fun pickGtshellDocument(callback: (Uri?) -> Unit) {
        gtshellDocumentCallback = callback
        try {
            // Document providers use different MIME types for vCard and XML.
            gtshellDocument.launch(arrayOf("*/*"))
        } catch (error: RuntimeException) {
            gtshellDocumentCallback = null
            throw error
        }
    }

    private fun launchGame(entry: GameEntry) {
        if (libraryBusy || firstImportActive || launchPending) return
        launchPending = true
        lifecycleScope.launch {
            try {
                if (entry.isGizmondoShell) {
                    val options = withContext(Dispatchers.IO) {
                        JSONObject(NativeBridge.readGtshellOptions(rootDir, entry.id)).apply {
                            if (has("error")) error(getString("error"))
                        }
                    }
                    GtshellOptions(this@MainActivity, rootDir, entry, options, ::pickGtshellDocument,
                        ::handleHostKeyEvent,
                        onLaunch = { startGame(entry) }, onDismiss = { launchPending = false }).show()
                    return@launch
                }
                val result = withContext(Dispatchers.IO) {
                    Triple(NativeBridge.isColorsGame(rootDir, entry.id),
                        JSONArray(NativeBridge.colorsLanguages(rootDir, entry.id)),
                        JSONObject(NativeBridge.readConfig(rootDir)))
                }
                if (!result.first) {
                    launchPending = false
                    startGame(entry)
                    return@launch
                }
                showColorsStartup(entry, result.second, result.third)
            } catch (error: Exception) {
                launchPending = false
                Snackbar.make(recycler, error.message ?: "Could not read launch options", Snackbar.LENGTH_LONG).show()
            }
        }
    }

    private fun showColorsStartup(entry: GameEntry, languages: JSONArray, config: JSONObject) {
        lateinit var dialog: AlertDialog
        val content = android.widget.LinearLayout(this).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            val padding = (20 * resources.displayMetrics.density).toInt()
            setPadding(padding, padding, padding, padding)
        }
        fun label(text: String): TextView = TextView(this).apply { this.text = text }.also { content.addView(it) }
        fun spinner(labels: List<String>) = android.widget.Spinner(this).also {
            it.adapter = android.widget.ArrayAdapter(this, android.R.layout.simple_spinner_dropdown_item, labels)
            content.addView(it)
        }
        fun field(title: String, value: String, coordinates: Boolean = false, sectionTitle: Boolean = false): android.widget.EditText {
            val heading = label(title)
            if (sectionTitle) {
                heading.setTypeface(heading.typeface, android.graphics.Typeface.BOLD)
                heading.textSize = 18f
                heading.setPadding(0, 0, 0, (8 * resources.displayMetrics.density).toInt())
            }
            return android.widget.EditText(this).also {
                it.setText(value)
                it.setSingleLine(true)
                if (coordinates) it.inputType = android.text.InputType.TYPE_CLASS_NUMBER or android.text.InputType.TYPE_NUMBER_FLAG_DECIMAL or android.text.InputType.TYPE_NUMBER_FLAG_SIGNED
                content.addView(it)
            }
        }
        val ids = (0 until languages.length()).map { languages.getJSONObject(it).getString("id") }
        val labels = (0 until languages.length()).map { languages.getJSONObject(it).getString("label") }
        val language = if (ids.size > 1) {
            label("Language")
            spinner(labels).apply {
                val previous = ids.indexOf(config.optString("colors_language", "english"))
                setSelection(if (previous >= 0) previous else ids.indexOf("english").coerceAtLeast(0))
            }
        } else {
            label("Language: ${labels.firstOrNull() ?: "English"}")
            null
        }
        val fakeGps = androidx.appcompat.widget.SwitchCompat(this).apply {
            text = "Fake GPS"
            isChecked = false
        }
        content.addView(fakeGps)
        val mode = spinner(listOf("Near Eiffel Tower (within 800 m)", "Manual coordinates"))
        mode.setSelection(if (config.optBoolean("gps_fixed_random")) 0 else 1)
        val manualGpsStart = content.childCount
        val latitude = field("Latitude", config.optDouble("gps_fixed_latitude", 0.0).toString(), true)
        val longitude = field("Longitude", config.optDouble("gps_fixed_longitude", 0.0).toString(), true)
        label("Decimal coordinates: north/east positive, south/west negative.")
        label("Fake GPS replaces device location for this launch.")
        val fillStatus = TextView(this)
        val fillGps = android.widget.Button(this).apply { text = "Fill GPS" }
        content.addView(fillGps)
        content.addView(fillStatus)
        val manualGpsViews = (manualGpsStart until content.childCount).map { content.getChildAt(it) }
        fillStatus.text = "Copy the latest known position, or request a new fix."
        fun fillDevicePosition() {
            if (!dialog.isShowing || colorsGpsRequest != null) return
            val permissions = GpsHost.permissions()
            val granted = permissions.any {
                androidx.core.content.ContextCompat.checkSelfPermission(this, it) == android.content.pm.PackageManager.PERMISSION_GRANTED
            }
            if (!granted) {
                pendingGpsFill = { fillDevicePosition() }
                gpsFillPermissions.launch(permissions)
                return
            }
            fillGps.isEnabled = false
            fillStatus.text = "Waiting for device position…"
            colorsGpsRequest = DevicePositionRequest(this) { location, message ->
                colorsGpsRequest = null
                if (dialog.isShowing) {
                    fillGps.isEnabled = true
                    if (location != null) {
                        latitude.setText(location.latitude.toString())
                        longitude.setText(location.longitude.toString())
                        val timestamp = java.text.DateFormat.getDateTimeInstance().format(java.util.Date(location.time))
                        fillStatus.text = "Coordinates copied (position: $timestamp)"
                        // Filling coordinates never enables Fake GPS or saves the draft.
                    } else {
                        fillStatus.text = message ?: "No position available"
                    }
                }
            }
            colorsGpsRequest?.start()
        }
        cancelColorsGpsFill = {
            if (colorsGpsRequest != null) {
                colorsGpsRequest?.close()
                colorsGpsRequest = null
                fillGps.isEnabled = true
                fillStatus.text = "Position request canceled. Tap Fill GPS to try again."
            }
        }
        fillGps.setOnClickListener { fillDevicePosition() }
        fun updateGpsControls() {
            mode.isEnabled = fakeGps.isChecked
            val manual = fakeGps.isChecked && mode.selectedItemPosition == 1
            manualGpsViews.forEach { it.visibility = if (manual) View.VISIBLE else View.GONE }
            latitude.isEnabled = manual
            longitude.isEnabled = manual
            if (!manual) cancelColorsGpsFill?.invoke()
        }
        fakeGps.setOnCheckedChangeListener { _, _ -> updateGpsControls() }
        mode.onItemSelectedListener = object : android.widget.AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: android.widget.AdapterView<*>?, view: View?, position: Int, id: Long) { updateGpsControls() }
            override fun onNothingSelected(parent: android.widget.AdapterView<*>?) {}
        }
        updateGpsControls()
        content.addView(View(this).apply { setBackgroundColor(android.graphics.Color.GRAY) }, android.widget.LinearLayout.LayoutParams(
            android.widget.LinearLayout.LayoutParams.MATCH_PARENT,
            (1 * resources.displayMetrics.density).toInt().coerceAtLeast(1),
        ).apply {
            topMargin = (20 * resources.displayMetrics.density).toInt()
            bottomMargin = (16 * resources.displayMetrics.density).toInt()
        })
        val server = field("Colors multiplayer server", config.optString("colors_server_url"), sectionTitle = true)
        label("Host, IP or HTTP(S) origin. Leave empty to use the public Colors server.")
        val unlockTurf = android.widget.Button(this).apply {
            text = "Unlock Turf Wars + Tag Editor"
        }
        content.addView(unlockTurf)
        unlockTurf.setOnClickListener {
            unlockTurf.isEnabled = false
            dialog.setCancelable(false)
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).isEnabled = false
            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).isEnabled = false
            unlockTurf.text = "Unlocking Turf Wars + Tag Editor…"
            lifecycleScope.launch {
                try {
                    val result = withContext(Dispatchers.IO) {
                        JSONObject(NativeBridge.unlockColorsTurfWars(rootDir, entry.id))
                    }
                    if (dialog.isShowing) {
                        val message = if (result.optBoolean("ok")) {
                            result.optString("message")
                        } else result.optString("error", "Could not unlock Colors menus")
                        AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys()).setTitle("Unlock Turf Wars + Tag Editor")
                            .setMessage(message).setPositiveButton(android.R.string.ok, null).show()
                    }
                } catch (error: Exception) {
                    if (dialog.isShowing) AlertDialog.Builder(this@MainActivity).setOnKeyListener(DialogMenuKeys()).setTitle("Unlock Turf Wars + Tag Editor")
                        .setMessage(error.message ?: "Could not unlock Colors menus")
                        .setPositiveButton(android.R.string.ok, null).show()
                } finally {
                    if (dialog.isShowing) {
                        unlockTurf.text = "Unlock Turf Wars + Tag Editor"
                        unlockTurf.isEnabled = true
                        dialog.setCancelable(true)
                        dialog.getButton(AlertDialog.BUTTON_POSITIVE).isEnabled = true
                        dialog.getButton(AlertDialog.BUTTON_NEGATIVE).isEnabled = true
                    }
                }
            }
        }
        dialog = AlertDialog.Builder(this).setOnKeyListener(DialogMenuKeys())
            .setTitle("Colors startup")
            .setView(android.widget.ScrollView(this).apply { addView(content) })
            .setPositiveButton("Start", null)
            .setNegativeButton(android.R.string.cancel, null)
            .create()
        dialog.setOnDismissListener {
            cancelColorsGpsFill?.invoke()
            cancelColorsGpsFill = null
            pendingGpsFill = null
            launchPending = false
        }
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                pendingGpsFill = null
                cancelColorsGpsFill?.invoke()
                val lat = latitude.text.toString().trim().replace(',', '.').toDoubleOrNull()
                val lon = longitude.text.toString().trim().replace(',', '.').toDoubleOrNull()
                if (fakeGps.isChecked && mode.selectedItemPosition == 1 &&
                    (lat == null || lon == null || !lat.isFinite() || !lon.isFinite() || lat !in -90.0..90.0 || lon !in -180.0..180.0)) {
                    android.widget.Toast.makeText(this, "Invalid coordinates: latitude −90..90, longitude −180..180", android.widget.Toast.LENGTH_LONG).show()
                    return@setOnClickListener
                }
                val input = server.text.toString().trim()
                val origin = if (input.isEmpty() || input.contains("://")) input else "http://$input"
                val uri = android.net.Uri.parse(origin)
                if (origin.isNotEmpty() && (uri.scheme !in listOf("http", "https") || uri.host.isNullOrBlank() || !uri.userInfo.isNullOrBlank() || !uri.query.isNullOrBlank() || !uri.fragment.isNullOrBlank() || (uri.path ?: "") !in listOf("", "/"))) {
                    server.error = "Enter a host or HTTP(S) origin without a path"
                    return@setOnClickListener
                }
                val selected = language?.let { ids[it.selectedItemPosition] } ?: ids.firstOrNull() ?: "english"
                val fixedEnabled = fakeGps.isChecked
                val fixedRandom = mode.selectedItemPosition == 0
                unlockTurf.isEnabled = false
                dialog.setCancelable(false)
                dialog.getButton(AlertDialog.BUTTON_NEGATIVE).isEnabled = false
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).isEnabled = false
                lifecycleScope.launch {
                    try {
                        val saved = withContext(Dispatchers.IO) {
                            val original = NativeBridge.readConfig(rootDir)
                            val latest = JSONObject(original)
                            if (latest.has("ok") && !latest.optBoolean("ok")) return@withContext latest
                            latest.put("colors_language", selected)
                            latest.put("gps_fixed_enabled", fixedEnabled)
                            latest.put("gps_fixed_random", fixedRandom)
                            if (lat != null && lat.isFinite() && lat in -90.0..90.0) latest.put("gps_fixed_latitude", lat)
                            if (lon != null && lon.isFinite() && lon in -180.0..180.0) latest.put("gps_fixed_longitude", lon)
                            latest.put("colors_server_url", origin.trimEnd('/'))
                            JSONObject(NativeBridge.writeConfigChanges(rootDir, original, latest.toString()))
                        }
                        if (saved.optBoolean("ok")) { dialog.dismiss(); startGame(entry) }
                        else {
                            unlockTurf.isEnabled = true
                            dialog.setCancelable(true)
                            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).isEnabled = true
                            dialog.getButton(AlertDialog.BUTTON_POSITIVE).isEnabled = true
                            Snackbar.make(recycler, saved.optString("error", "Could not save options"), Snackbar.LENGTH_LONG).show()
                        }
                    } catch (error: Exception) {
                        unlockTurf.isEnabled = true
                        dialog.setCancelable(true)
                        dialog.getButton(AlertDialog.BUTTON_NEGATIVE).isEnabled = true
                        dialog.getButton(AlertDialog.BUTTON_POSITIVE).isEnabled = true
                        Snackbar.make(recycler, error.message ?: "Could not save options", Snackbar.LENGTH_LONG).show()
                    }
                }
            }
        }
        dialog.show()
    }

    private fun startGame(entry: GameEntry) {
        if (libraryBusy || firstImportActive) return
        startActivity(
            Intent(this, GameActivity::class.java)
                .putExtra(GameActivity.EXTRA_GAME_ID, entry.id)
                .putExtra(GameActivity.EXTRA_GAME_NAME, entry.displayName)
                .putExtra(GameActivity.EXTRA_WINDOWS_CE, entry.isWindowsCe)
                .putExtra(GameActivity.EXTRA_SUPPORTS_ACT_SYNC, entry.supportsActSync),
        )
    }
}
