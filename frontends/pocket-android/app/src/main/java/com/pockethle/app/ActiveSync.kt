package com.pockethle.app

import android.app.AlertDialog
import android.provider.ContactsContract.CommonDataKinds.Phone
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import org.json.JSONArray
import org.json.JSONObject

private enum class DocumentAction(val command: String) { SEND("send"), IMPORT("import") }

internal fun showActiveSync(activity: GameActivity, currentSession: () -> Long) {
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
    fun update(action: String) {
        val handle = currentSession()
        if (handle == 0L || activity.isDestroyed) return
        status.text = NativeBridge.nativeActiveSync(handle, action, "", "")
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
    fun browseDevice(saveAs: String? = null, path: String = "", select: (File) -> Unit) {
        if (session == 0L || currentSession() != session || activity.isDestroyed) return
        val folder = File("/", path)
        val prompt = if (saveAs == null) "Choose a file" else "Save $saveAs here"
        val dialog = AlertDialog.Builder(activity).setOnKeyListener(DialogMenuKeys())
            .setTitle("Device · $prompt")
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
            val items = rows.filter { (_, dir) -> dir || saveAs == null }
            val builder = AlertDialog.Builder(activity).setOnKeyListener(DialogMenuKeys())
                .setTitle("Device · $prompt\n${folder.path}")
                .setNegativeButton("Cancel", null)
                .setItems(items.map { (name, dir) -> if (dir) "$name/" else name }.toTypedArray()) { _, index ->
                    val (name, dir) = items[index]
                    val next = if (path.isEmpty()) name else "$path/$name"
                    val file = File("/", next)
                    when {
                        currentSession() != session -> Unit
                        dir -> browseDevice(saveAs, next, select)
                        else -> select(file)
                    }
                }
            if (path.isNotEmpty()) {
                builder.setNeutralButton("Up") { _, _ ->
                    browseDevice(saveAs, path.substringBeforeLast('/', ""), select)
                }
            }
            if (saveAs != null) {
                builder.setPositiveButton("Use current folder") { _, _ ->
                    if (currentSession() == session) select(File(folder, saveAs))
                }
            }
            picker = builder.show()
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
    var profile: String? = null
    var documentJob: Job? = null
    fun documentTask(block: suspend () -> Unit) {
        documentJob = activity.lifecycleScope.launch {
            try {
                block()
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                Toast.makeText(activity, error.message ?: "Document unavailable.", Toast.LENGTH_LONG).show()
            }
        }
    }
    fun active() = currentSession() == session && !activity.isFinishing && !activity.isDestroyed
    suspend fun transfer(target: String, command: String, file: File, remote: String) =
        withContext(Dispatchers.Main.immediate) {
            if (!active()) return@withContext
            val state = NativeBridge.nativeActiveSync(session, "status", "", "")
            check(state.startsWith("{") && JSONObject(state).optString("profile") == target) {
                "ActSync image changed. Choose the file again."
            }
            val result = NativeBridge.nativeActiveSync(session, command, file.path, remote)
            check(result == "Working…") { result }
            // JNI queues the path. Closing the panel must not unlink it mid-transfer.
            withContext(NonCancellable) {
                while (active()) {
                    delay(100)
                    if (!active()) break
                    val raw = NativeBridge.nativeActiveSync(session, "status", "", "")
                    if (raw.startsWith("{") && !JSONObject(raw).optBoolean("busy")) break
                }
            }
        }
    fun choose(action: DocumentAction) {
        val target = profile ?: return
        if (documentJob?.isActive == true) return
        documentTask {
            val uri = activity.pickSyncDocument() ?: return@documentTask
            val document = activity.contentResolver.syncDocument(uri, action == DocumentAction.SEND)
            if (!active()) return@documentTask
            suspend fun submit(remote: String = "") {
                document.stage(activity.cacheDir, {
                    activity.contentResolver.openInputStream(uri) ?: error("Cannot open document.")
                }) { file ->
                    transfer(target, action.command, file, remote)
                }
            }
            when (action) {
                DocumentAction.SEND -> browseDevice(saveAs = document.name) { dest ->
                    documentTask { submit(dest.path.replace('/', '\\')) }
                }
                DocumentAction.IMPORT -> submit()
            }
        }
    }
    fun saveDocument(target: String, name: String, remote: File? = null) {
        val format = if (remote == null) name.substringAfterLast('.') else "tmp"
        documentTask {
            val saved = saveSyncDocument(
                activity.cacheDir, format,
                produce = { file ->
                    if (remote == null) transfer(target, "export", file, "")
                    else transfer(target, "receive", file, remote.path.replace('/', '\\'))
                },
                choose = { if (active()) activity.pickSyncDocument(name, folder = format == "mail") else null },
                write = activity.contentResolver::writeSyncDocument
            )
            if (active()) Toast.makeText(activity, if (saved) "Saved" else "Save cancelled", Toast.LENGTH_SHORT).show()
        }
    }
    val send = button("Send Files") { choose(DocumentAction.SEND) }
    val receive = button("Receive Files") {
        val target = profile ?: return@button
        browseDevice { remote -> saveDocument(target, remote.name, remote) }
    }
    val importFile = button("Import to library") { choose(DocumentAction.IMPORT) }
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
    val exportFile = button("Export library") {
        val target = profile ?: return@button
        val formats = listOf(
            "zip" to "Full library",
            "vcf" to "Contacts",
            "ics" to "Calendar",
            "eml" to "Single message",
            "mail" to "All messages in a folder"
        )
        picker = AlertDialog.Builder(activity).setOnKeyListener(DialogMenuKeys())
            .setTitle("Export library")
            .setItems(formats.map { (ext, label) -> "$label (.$ext)" }.toTypedArray()) { _, index ->
                if (active()) saveDocument(target, "library.${formats[index].first}")
            }
            .setNegativeButton("Cancel", null)
            .show()
    }
    val sync = button("Sync now") { update("sync") }
    val dialog = AlertDialog.Builder(activity).setOnKeyListener(DialogMenuKeys())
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
            val busy = reading || documentJob?.isActive == true || state.optBoolean("busy")
            listOf(contacts, importFile).forEach { it.isEnabled = !busy && profile != null }
            exportFile.isEnabled = !busy && profile != null
            enable.isEnabled = !connected && !busy && !state.isNull("profile")
            listOf(disconnect, sync).forEach { it.isEnabled = connected && !busy }
            send.isEnabled = connected && !busy && profile != null
            receive.isEnabled = send.isEnabled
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
        documentJob?.cancel()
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
