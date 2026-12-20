package com.pockethle.app

import android.app.Activity
import android.app.AlertDialog
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import java.io.File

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
    fun button(value: String, action: () -> Unit) {
        panel.addView(Button(activity).apply {
            text = value
            setOnClickListener { action() }
        })
    }
    button("Enable ActiveSync") { update("enable") }
    button("Disconnect") { update("disable") }
    label("Android folder: ${root.absolutePath}")
    val name = input("Local filename")
    val device = input("\\My Documents\\example.txt")
    fun transfer(action: String) {
        val file = name.text.toString()
        if (file.isBlank() || file == "." || file == ".." || '/' in file || '\\' in file) {
            name.error = "Enter a filename without a directory"
            return
        }
        update(action, File(root, file).absolutePath, device.text.toString())
    }
    button("Send to device") { transfer("send") }
    button("Copy to Android") { transfer("receive") }
    label("Local library · enter a .vcf, .ics or .eml filename above. Export multiple messages to a new .mail folder.")
    button("Import to library") { transfer("import") }
    button("Export library") { transfer("export") }
    button("Sync now") { update("sync") }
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
    button("Sync deletions") {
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
            if (activity.isFinishing || currentSession() == 0L) {
                dialog.dismiss()
                return
            }
            update()
            status.postDelayed(this, 500)
        }
    }
    dialog.setOnDismissListener { status.removeCallbacks(poll) }
    poll.run()
}
