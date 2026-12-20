package com.pockethle.app

import android.app.AlertDialog
import android.provider.ContactsContract.CommonDataKinds.Phone
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import org.json.JSONArray
import org.json.JSONObject

private enum class PickerAction { SEND, RECEIVE, IMPORT, EXPORT, REMOVE }

private enum class SessionAction(val label: String) {
    SETTINGS("Settings"), ACT_SYNC("ActSync"), EXIT("Exit emulation")
}

internal fun showSessionMenu(
    activity: GameActivity,
    currentSession: () -> Long,
    supportsActSync: Boolean,
    settings: () -> Unit,
    stop: () -> Unit
) {
    val session = currentSession()
    val actions = SessionAction.entries.filter { supportsActSync || it != SessionAction.ACT_SYNC }
    AlertDialog.Builder(activity)
        .setTitle("PocketHLE")
        .setItems(actions.map { it.label }.toTypedArray()) { _, index ->
            if (currentSession() != session || activity.isFinishing || activity.isDestroyed) return@setItems
            when (actions[index]) {
                SessionAction.SETTINGS -> settings()
                SessionAction.EXIT -> stop()
                SessionAction.ACT_SYNC -> if (session != 0L) {
                    showActiveSync(activity, currentSession)
                } else {
                    Toast.makeText(activity, "Session is starting", Toast.LENGTH_SHORT).show()
                }
            }
        }
        .setNegativeButton("Cancel", null)
        .show()
}

/** Transfers use an app-private exchange directory, without broad storage permissions. */
internal fun showActiveSync(activity: GameActivity, currentSession: () -> Long) {
    val root = activity.getExternalFilesDir("sync")
    val panel = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        val pad = (16 * resources.displayMetrics.density).toInt()
        setPadding(pad, pad, pad, pad)
    }
    fun label(value: String) = TextView(activity).apply {
        text = value
        panel.addView(this)
    }
    label("F4 connects and syncs. New files up to 16 MiB.")
    val status = label("")
    fun update(action: String = "", local: String = "", remote: String = "") {
        val handle = currentSession()
        if (handle == 0L || activity.isDestroyed) return
        status.text = NativeBridge.nativeActiveSync(handle, action, local, remote)
    }
    fun button(value: String, action: () -> Unit) = Button(activity).apply {
        text = value
        setOnClickListener { action() }
        panel.addView(this)
    }
    val enable = button("Enable ActSync") { update("enable") }
    val disconnect = button("Disconnect") { update("disable") }
    val identity = label("")
    val counts = label("")
    var picker: AlertDialog? = null
    val session = currentSession()
    fun confirm(message: String, action: () -> Unit) {
        picker = AlertDialog.Builder(activity)
            .setTitle("Confirm deletion")
            .setMessage(message)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Delete") { _, _ -> if (currentSession() == session) action() }
            .show()
    }
    val formats = setOf("vcf", "ics", "eml")
    fun exportTo(folder: File) {
        val name = EditText(activity).apply {
            setSingleLine()
            setText("library.zip")
            selectAll()
        }
        val save = AlertDialog.Builder(activity)
            .setTitle("Export · .zip, .vcf, .ics, .eml or .mail")
            .setView(name)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Export", null)
            .show()
        picker = save
        save.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
            val leaf = name.text.toString()
            val file = File(folder, leaf)
            if (leaf.any { it in "/\\:" } || file.extension.lowercase() !in formats + setOf("zip", "mail")) {
                name.error = "Choose a .zip, .vcf, .ics, .eml or .mail name"
            } else if (file.exists()) {
                name.error = "Choose a new name"
            } else {
                if (currentSession() == session) update("export", file.path)
                save.dismiss()
            }
        }
    }
    fun browse(action: PickerAction, source: File? = null, path: String = "") {
        if (session == 0L || currentSession() != session || activity.isDestroyed) return
        val send = action == PickerAction.SEND
        val transfer = send || action == PickerAction.RECEIVE
        val guest = transfer && send == (source != null)
        val base = if (guest) File("/") else root ?: return
        val folder = File(base, path)
        val title = if (guest) "Device" else "Android"
        val prompt = when (action) {
            PickerAction.EXPORT -> "Choose an export folder"
            PickerAction.IMPORT -> "Import .vcf, .ics or .eml"
            PickerAction.REMOVE -> "Choose exact matches to remove"
            else -> if (source == null) "Choose a file" else "Save ${source.name} here"
        }
        val dialog = AlertDialog.Builder(activity)
            .setTitle("$title · $prompt")
            .setMessage("${folder.path}\nReading folder…")
            .setNegativeButton("Cancel", null)
            .show()
        picker = dialog
        fun fail(error: String) {
            dialog.dismiss()
            Toast.makeText(activity, error, Toast.LENGTH_LONG).show()
        }
        fun display(rows: List<Pair<String, Boolean>>) {
            if (!dialog.isShowing || currentSession() != session || activity.isDestroyed) return
            dialog.dismiss()
            val items = rows.filter { (name, dir) ->
                dir || (source == null && action != PickerAction.EXPORT &&
                    (transfer || File(name).extension.lowercase() in formats))
            }
            val builder = AlertDialog.Builder(activity)
                .setTitle("$title · $prompt\n${folder.path}")
                .setNegativeButton("Cancel", null)
                .setItems(items.map { (name, dir) -> if (dir) "$name/" else name }.toTypedArray()) { _, index ->
                    val (name, dir) = items[index]
                    val next = if (path.isEmpty()) name else "$path/$name"
                    val file = File(base, next)
                    when {
                        currentSession() != session -> Unit
                        dir -> browse(action, source, next)
                        action == PickerAction.IMPORT -> update("import", file.path)
                        action == PickerAction.REMOVE -> confirm("Remove exact matches from $next in this image’s library?") {
                            update("remove", file.path)
                        }
                        else -> browse(action, file)
                    }
                }
            if (path.isNotEmpty()) {
                builder.setNeutralButton("Up") { _, _ -> browse(action, source, path.substringBeforeLast('/', "")) }
            }
            if (action == PickerAction.EXPORT) {
                builder.setPositiveButton("Use current folder") { _, _ ->
                    if (currentSession() == session) exportTo(folder)
                }
            } else if (source != null) {
                builder.setPositiveButton("Use current folder") { _, _ ->
                    if (currentSession() == session) {
                        val dest = File(folder, source.name)
                        val local = if (send) source else dest
                        val remote = if (send) dest else source
                        update(if (send) "send" else "receive", local.path, remote.path.replace('/', '\\'))
                    }
                }
            }
            picker = builder.show()
        }
        if (!guest) {
            kotlin.concurrent.thread(name = "ActSync file browser") {
                val rows = runCatching {
                    check(folder.canonicalFile == folder.absoluteFile)
                    checkNotNull(folder.listFiles()).filter {
                        it.canonicalFile == it.absoluteFile && (it.isFile || it.isDirectory) &&
                            '\\' !in it.name && ':' !in it.name
                    }.map { it.name to it.isDirectory }
                        .sortedWith(compareBy({ !it.second }, { it.first.lowercase() }))
                }
                activity.runOnUiThread {
                    if (dialog.isShowing) rows.fold(::display) { fail("Cannot read folder") }
                }
            }
            return
        }
        fun read(action: String) {
            if (!dialog.isShowing || currentSession() != session || activity.isDestroyed) return
            val result = NativeBridge.nativeActiveSync(session, action, "", folder.path)
            if (result.isEmpty()) {
                panel.postDelayed({ read("pollList") }, 60)
                return
            }
            if (!result.startsWith("[")) return fail(result)
            val entries = JSONArray(result)
            display(List(entries.length()) { i ->
                val row = entries.getJSONArray(i)
                row.getString(0) to row.getBoolean(2)
            })
        }
        read("list")
    }
    val send = button("Send Files") { browse(PickerAction.SEND) }
    val receive = button("Receive Files") { browse(PickerAction.RECEIVE) }
    label(root?.let { "Android folder: ${it.absolutePath}" } ?: "Exchange folder unavailable")
    label("Export .zip for the full library or .vcf, .ics, .eml or .mail for individual collections.")
    val importFile = button("Import to library") { browse(PickerAction.IMPORT) }
    var profile: String? = null
    var importing: Job? = null
    val contacts = button("Import contacts from this device") {
        val target = profile ?: return@button
        if (importing?.isActive == true) return@button
        importing = activity.lifecycleScope.launch {
            try {
                check(activity.requestContactsPermission()) { "Contacts access denied. You can import a vCard instead." }
                val cards = activity.readContactCards()
                if (currentSession() != session || activity.isFinishing || activity.isDestroyed) return@launch
                val result = NativeBridge.nativeActiveSync(session, "importVcards", cards, target)
                if (result != "Working…") Toast.makeText(activity, result, Toast.LENGTH_LONG).show()
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                Toast.makeText(activity, error.message ?: "Contact import failed.", Toast.LENGTH_LONG).show()
            }
        }
    }
    val exportFile = button("Export library") { browse(PickerAction.EXPORT) }
    val sync = button("Sync now") { update("sync") }
    val remove = button("Remove exact file matches") { browse(PickerAction.REMOVE) }
    val deletions = button("Sync deletions") {
        confirm("Apply missing records in both directions? This can remove records from the library and this device.") {
            update("deletions")
        }
    }
    val dialog = AlertDialog.Builder(activity)
        .setTitle("ActSync (F4)")
        .setView(ScrollView(activity).apply { addView(panel) })
        .setNegativeButton("Close", null)
        .show()
    val poll = object : Runnable {
        override fun run() {
            if (!dialog.isShowing) return
            if (activity.isFinishing || currentSession() != session || session == 0L) {
                dialog.dismiss()
                return
            }
            val raw = NativeBridge.nativeActiveSync(session, "status", "", "")
            val state = if (raw.startsWith("{")) JSONObject(raw) else JSONObject()
            val connected = state.optBoolean("connected")
            profile = if (state.isNull("profile")) null else state.getString("profile")
            val reading = importing?.isActive == true
            val busy = reading || state.optBoolean("busy")
            contacts.isEnabled = !busy && profile != null
            listOf(importFile, exportFile, remove).forEach {
                it.isEnabled = root != null && !busy && !state.isNull("profile")
            }
            enable.isEnabled = !connected && !busy && !state.isNull("profile")
            listOf(disconnect, sync, deletions).forEach { it.isEnabled = connected && !busy }
            listOf(send, receive).forEach { it.isEnabled = root != null && connected && !busy }
            identity.text = if (connected) {
                val partner = if (state.isNull("partner")) "" else " · Partnership %08X".format(state.getLong("partner"))
                "Connected · ${state.optString("profile")}$partner"
            } else ""
            val data = state.optJSONObject("counts")
            fun value(key: String, i: Int): String {
                val array = data?.optJSONArray(key) ?: return "—"
                return if (array.isNull(i)) "—" else array.getInt(i).toString()
            }
            val last = when {
                data == null || data.isNull("local") -> "—"
                data.isNull("last_sync_ms") -> "Never"
                else -> java.text.DateFormat.getDateTimeInstance().format(java.util.Date(data.getLong("last_sync_ms")))
            }
            counts.text = listOf("Contacts", "Calendar", "Tasks", "Inbox").mapIndexed { i, label ->
                "$label    ${value("local", i)} / ${value("remote", i)}"
            }.joinToString("\n", prefix = "Last successful sync: $last\nLibrary / Device\n")
            status.text = when {
                reading -> "Reading contacts…"
                busy -> "Working…"
                raw.startsWith("{") -> state.optString("message").ifBlank { "Start a Windows CE image or GTShell first." }
                else -> raw
            }
            status.postDelayed(this, 500)
        }
    }
    dialog.setOnDismissListener {
        importing?.cancel()
        picker?.dismiss()
        status.removeCallbacks(poll)
    }
    poll.run()
}

private suspend fun GameActivity.readContactCards(): String = withContext(Dispatchers.IO) {
    val cursor = contentResolver.query(
        Phone.CONTENT_URI, arrayOf(Phone.DISPLAY_NAME, Phone.NUMBER), null, null, null
    ) ?: error("Could not read contacts.")
    cursor.use {
        val batch = ContactCards()
        while (it.moveToNext()) {
            ensureActive()
            batch.add(it.getString(0), it.getString(1))
        }
        batch.finish()
    }
}

// One card per distinct phone row. Keep the same limits as file imports and
// reject an oversized batch before submitting any part of it.
internal class ContactCards {
    private val cards = linkedSetOf<String>()
    private var bytes = 0

    fun add(displayName: String?, phone: String?) {
        val name = displayName?.trim().orEmpty()
        val number = phone?.trim().orEmpty()
        if (name.isEmpty() || number.isEmpty()) return
        check('\u0000' !in name && '\u0000' !in number) { "Invalid contact data." }
        check(name.length <= 1024 && number.length <= 128) { "Contact name or phone number too long." }
        val card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:${escape(name)}\r\nTEL;TYPE=CELL:${escape(number)}\r\nEND:VCARD\r\n"
        if (!cards.add(card)) return
        bytes += card.toByteArray().size
        check(cards.size <= 5000 && bytes <= 8 * 1024 * 1024) { "Contact import exceeds the ActSync limit." }
    }

    private fun escape(value: String) = value.replace("\\", "\\\\").replace(",", "\\,")
        .replace(";", "\\;").replace('\r', ' ').replace('\n', ' ')

    fun finish(): String {
        check(cards.isNotEmpty()) { "No contacts with a name and phone number found." }
        return cards.joinToString("")
    }
}
