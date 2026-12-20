package com.pockethle.app

import android.app.Activity
import android.app.AlertDialog
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import java.io.File
import org.json.JSONArray
import org.json.JSONObject

/** Transfers use an app-private exchange directory, without broad storage permissions. */
internal fun showActiveSync(activity: Activity, currentSession: () -> Long) {
    val root = activity.getExternalFilesDir("ActiveSync") ?: return
    val panel = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        val pad = (16 * resources.displayMetrics.density).toInt()
        setPadding(pad, pad, pad, pad)
    }
    fun label(value: String) = TextView(activity).apply {
        text = value
        panel.addView(this)
    }
    fun input(value: String) = EditText(activity).apply {
        hint = value
        setSingleLine()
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
    val enable = button("Enable ActiveSync") { update("enable") }
    val disconnect = button("Disconnect") { update("disable") }
    val identity = label("")
    val counts = label("")
    var picker: AlertDialog? = null
    val session = currentSession()
    fun browse(send: Boolean, source: File? = null, path: String = "") {
        if (session == 0L || currentSession() != session || activity.isDestroyed) return
        val guest = send == (source != null)
        val base = if (guest) File("/") else root
        val folder = File(base, path)
        val title = if (guest) "Device" else "Android"
        val prompt = if (source == null) "Choose a file" else "Save ${source.name} here"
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
            val items = rows.filter { source == null || it.second }
            val builder = AlertDialog.Builder(activity)
                .setTitle("$title · $prompt\n${folder.path}")
                .setNegativeButton("Cancel", null)
                .setItems(items.map { (name, dir) -> if (dir) "$name/" else name }.toTypedArray()) { _, index ->
                    val (name, dir) = items[index]
                    val next = if (path.isEmpty()) name else "$path/$name"
                    if (dir) browse(send, source, next) else browse(send, File(base, next))
                }
            if (path.isNotEmpty()) {
                builder.setNeutralButton("Up") { _, _ -> browse(send, source, path.substringBeforeLast('/', "")) }
            }
            if (source != null) {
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
            kotlin.concurrent.thread(name = "ActiveSync file browser") {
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
    val send = button("Send Files") { browse(true) }
    val receive = button("Receive Files") { browse(false) }
    label("Android folder: ${root.absolutePath}")
    val name = input("Local filename")
    fun transfer(action: String) {
        val file = name.text.toString()
        if (file.isBlank() || file == "." || file == ".." || '/' in file || '\\' in file) {
            name.error = "Enter a filename without a directory"
            return
        }
        update(action, File(root, file).absolutePath, "")
    }
    label("Local library · enter a .vcf, .ics or .eml filename above. Export multiple messages to a new .mail folder.")
    button("Import to library") { transfer("import") }
    button("Export library") { transfer("export") }
    val sync = button("Sync now") { update("sync") }
    fun confirm(message: String, action: () -> Unit) {
        AlertDialog.Builder(activity)
            .setTitle("Confirm deletion")
            .setMessage(message)
            .setNegativeButton("Cancel", null)
            .setPositiveButton("Delete") { _, _ -> action() }
            .show()
    }
    button("Remove exact file matches") {
        confirm("Remove all matching records in ${name.text} from the local library?") { transfer("remove") }
    }
    val deletions = button("Sync deletions") {
        confirm("Apply missing records in both directions? This can remove records from the library and this device.") {
            update("deletions")
        }
    }
    val dialog = AlertDialog.Builder(activity)
        .setTitle("ActiveSync (F4)")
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
            val busy = state.optBoolean("busy")
            enable.isEnabled = !connected && !busy && !state.isNull("profile")
            listOf(disconnect, send, receive, sync, deletions).forEach { it.isEnabled = connected && !busy }
            identity.text = if (connected) {
                val partner = if (state.isNull("partner")) "" else " · Partnership %08X".format(state.getLong("partner"))
                "Connected · ${state.optString("profile")}$partner"
            } else ""
            val data = state.optJSONObject("counts")
            fun value(key: String, i: Int): String {
                val array = data?.optJSONArray(key) ?: return "—"
                return if (array.isNull(i)) "—" else array.getInt(i).toString()
            }
            counts.text = listOf("Contacts", "Calendar", "Tasks", "Inbox").mapIndexed { i, label ->
                "$label    ${value("local", i)} / ${value("remote", i)}"
            }.joinToString("\n", prefix = "Library / Device (last sync)\n")
            status.text = when {
                busy -> "Working…"
                raw.startsWith("{") -> state.optString("message").ifBlank { "Start a Windows CE image or GTShell first." }
                else -> raw
            }
            status.postDelayed(this, 500)
        }
    }
    dialog.setOnDismissListener {
        picker?.dismiss()
        status.removeCallbacks(poll)
    }
    poll.run()
}
