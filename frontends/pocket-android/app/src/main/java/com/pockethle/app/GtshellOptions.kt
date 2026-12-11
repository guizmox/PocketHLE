package com.pockethle.app

import android.content.DialogInterface
import android.net.Uri
import android.provider.BaseColumns
import android.provider.OpenableColumns
import android.provider.ContactsContract.CommonDataKinds.Phone
import android.text.InputFilter
import android.text.InputType
import android.view.KeyEvent
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.SeekBar
import android.widget.TextView
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.widget.SwitchCompat
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.ByteArrayOutputStream
import java.io.File
import org.json.JSONArray
import org.json.JSONObject

internal class GtshellOptions(
    private val activity: MainActivity,
    private val root: String,
    private val entry: GameEntry,
    private val options: JSONObject,
    private val pickDocument: ((Uri?) -> Unit) -> Unit,
    private val requestContactsPermission: ((Boolean) -> Unit) -> Unit,
    private val hostKey: (KeyEvent) -> Boolean,
    private val onLaunch: () -> Unit,
    private val onDismiss: () -> Unit,
) {
    fun show() {
        val content = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            val pad = (24 * resources.displayMetrics.density).toInt()
            setPadding(pad, pad / 2, pad, 0)
        }
        fun label(value: String) = TextView(activity).apply { text = value }.also { content.addView(it) }
        fun field(value: String, limit: Int) = EditText(activity).apply {
            setSingleLine()
            filters = arrayOf(InputFilter.LengthFilter(limit))
            setText(value)
        }.also { content.addView(it) }
        label(options.getString("host_radio_hint"))
        val simulated = SwitchCompat(activity).apply {
            text = options.getString("sim_emulation_label")
            isChecked = options.getBoolean("simulated_radio")
        }.also { content.addView(it) }
        val operatorLabel = label("Operator")
        val operator = field(options.getString("operator"), 32)
        val signalLabel = label("Signal quality")
        val signal = SeekBar(activity).apply {
            max = 100
            progress = options.getInt("signal_percent")
            contentDescription = "Signal quality"
        }.also { content.addView(it) }
        val identity = options.getJSONObject("identity")
        val radioFields = mutableListOf<View>(operatorLabel, operator, signalLabel, signal)
        fun identityField(title: String, key: String, limit: Int, keyboard: Int, visible: Boolean = true): EditText {
            val fieldVisibility = if (visible) View.VISIBLE else View.GONE
            radioFields.add(label(title).apply { visibility = fieldVisibility })
            return field(identity.getString(key), limit).apply {
                visibility = fieldVisibility
                inputType = keyboard
                radioFields.add(this)
            }
        }
        val imsi = identityField("IMSI", "imsi", 15, InputType.TYPE_CLASS_NUMBER, options.optBoolean("show_imsi_field"))
        val number = identityField(
            "SIM number", "number", options.getInt("max_sim_number_len"), InputType.TYPE_CLASS_PHONE,
        )
        fun updateRadioFields() {
            radioFields.forEach { it.isEnabled = simulated.isChecked }
            signalLabel.text = "Signal quality (${signal.progress}%)"
        }
        signal.setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
            override fun onProgressChanged(view: SeekBar, progress: Int, fromUser: Boolean) = updateRadioFields()
            override fun onStartTrackingTouch(view: SeekBar) = Unit
            override fun onStopTrackingTouch(view: SeekBar) = Unit
        })
        simulated.setOnCheckedChangeListener { _, _ -> updateRadioFields() }
        updateRadioFields()
        label("Server origin")
        val server = field(options.getString("server"), 512).apply {
            inputType = android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_URI
        }
        val serverRegistration = SwitchCompat(activity).apply {
            text = "Send registration to this server"
            isChecked = options.optBoolean("server_registration", true)
        }.also { content.addView(it) }
        val smartadds = SwitchCompat(activity).apply {
            text = "Enable SmartAdds"
            isChecked = options.optBoolean("smartadds", true)
        }.also { content.addView(it) }
        fun action(title: String) = Button(activity).apply { text = title }.also { content.addView(it) }
        val deviceContacts = action("Import contacts from this device")
        val contacts = action("Import contacts from vCard…")
        val sms = action("Import up to 100 SMS from XML…")
        val card = action(options.getString("import_sd_card_label"))
        val status = label("")
        val scroll = ScrollView(activity).apply { addView(content) }
        val dialog = ControllerDialog(activity, hostKey).apply {
            setTitle("GTShell options")
            setView(scroll)
            setButton(AlertDialog.BUTTON_NEGATIVE, activity.getText(android.R.string.cancel),
                null as DialogInterface.OnClickListener?)
            setButton(AlertDialog.BUTTON_POSITIVE, "Launch", null as DialogInterface.OnClickListener?)
            setOnDismissListener { onDismiss() }
            show()
            simulated.requestFocus()
        }
        val launch = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
        fun busy(value: Boolean) {
            listOf(deviceContacts, contacts, sms, card, launch, dialog.getButton(AlertDialog.BUTTON_NEGATIVE))
                .forEach { it.isEnabled = !value }
            dialog.setCancelable(!value)
            dialog.setCanceledOnTouchOutside(!value)
            dialog.controllerCancel = !value
        }
        fun importData(kind: String, load: () -> ByteArray) {
            activity.lifecycleScope.launch {
                try {
                    val count = withContext(Dispatchers.IO) {
                        val data = load()
                        checked(NativeBridge.importGtshellData(root, entry.id, kind, data)).getInt("count")
                    }
                    status.text = "Imported or updated $count records."
                } catch (error: CancellationException) {
                    throw error
                } catch (error: Exception) {
                    status.text = error.message ?: "Import failed."
                } finally {
                    busy(false)
                }
            }
        }
        val byteLimit = options.getInt("max_import_bytes")
        fun importFile(kind: String) {
            busy(true)
            try {
                pickDocument { uri ->
                    if (uri == null) busy(false)
                    else importData(kind) { readDocument(uri, byteLimit) }
                }
            } catch (error: RuntimeException) {
                status.text = error.message ?: "Could not open the file picker."
                busy(false)
            }
        }
        deviceContacts.setOnClickListener {
            busy(true)
            try {
                requestContactsPermission { granted ->
                    if (granted) {
                        importData("device_contacts") { readContacts(options.getInt("max_contacts"), byteLimit) }
                    } else {
                        status.text = "Contacts access was denied. You can import a vCard instead."
                        busy(false)
                    }
                }
            } catch (error: RuntimeException) {
                status.text = error.message ?: "Could not request Contacts access."
                busy(false)
            }
        }
        contacts.setOnClickListener { importFile("contacts") }
        sms.setOnClickListener { importFile("sms") }
        card.setOnClickListener {
            busy(true)
            try {
                pickDocument { uri ->
                    if (uri == null) {
                        busy(false)
                    } else {
                        val confirmation = ControllerDialog(activity, hostKey).apply {
                            setTitle("Replace GTShell SD card?")
                            setMessage("This replaces the current SD card. Any files and saves on that card will be removed.")
                            setButton(AlertDialog.BUTTON_NEGATIVE, "Cancel") { _, _ -> busy(false) }
                            setOnCancelListener { busy(false) }
                            setButton(AlertDialog.BUTTON_POSITIVE, "Replace SD Card") { _, _ ->
                                activity.lifecycleScope.launch {
                                    try {
                                        withContext(Dispatchers.IO) { importCard(uri) }
                                        status.text = "SD card imported."
                                    } catch (error: CancellationException) {
                                        throw error
                                    } catch (error: Exception) {
                                        status.text = error.message ?: "SD card import failed."
                                    } finally {
                                        busy(false)
                                    }
                                }
                            }
                        }
                        confirmation.show()
                    }
                }
            } catch (error: RuntimeException) {
                status.text = error.message ?: "Could not open the file picker."
                busy(false)
            }
        }
        launch.setOnClickListener {
            busy(true)
            activity.lifecycleScope.launch {
                try {
                    val updated = JSONObject()
                        .put("simulated_radio", simulated.isChecked)
                        .put("server_registration", serverRegistration.isChecked)
                        .put("smartadds", smartadds.isChecked)
                        .put("operator", operator.text.toString())
                        .put("signal_percent", signal.progress)
                        .put("identity", JSONObject()
                            .put("imsi", imsi.text.toString())
                            .put("number", number.text.toString()))
                        .put("server", server.text.toString())
                    withContext(Dispatchers.IO) {
                        checked(NativeBridge.writeGtshellOptions(root, entry.id, updated.toString()))
                    }
                    dialog.dismiss()
                    onLaunch()
                } catch (error: Exception) {
                    status.text = error.message ?: "Could not save GTShell options."
                    scroll.post { scroll.smoothScrollTo(0, status.bottom) }
                    busy(false)
                }
            }
        }
    }

    private fun checked(raw: String): JSONObject = JSONObject(raw).apply {
        if (has("error")) error(getString("error"))
    }

    private fun importCard(uri: Uri) {
        val resolver = activity.contentResolver
        val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: error("Could not read the SD card filename.")
        check(name.endsWith(".zip", ignoreCase = true) || name.endsWith(".vhd", ignoreCase = true)) {
            "Select an SD card ZIP or a fixed FAT VHD."
        }
        val cache = File.createTempFile("gtshell-card-", ".tmp", activity.cacheDir)
        try {
            resolver.openInputStream(uri)?.use { input ->
                cache.outputStream().use { output -> input.copyTo(output) }
            } ?: error("Could not open the selected SD card.")
            checked(NativeBridge.importGtshellCard(root, entry.id, cache.absolutePath, name))
        } finally {
            cache.delete()
        }
    }

    private fun readContacts(maxContacts: Int, byteLimit: Int): ByteArray {
        val contacts = JSONArray()
        val columns = arrayOf(Phone.DISPLAY_NAME, Phone.NUMBER)
        val cursor = activity.contentResolver.query(
            Phone.CONTENT_URI, columns, null, null, BaseColumns._ID,
        ) ?: error("Could not read the Contacts database.")
        cursor.use {
            while (contacts.length() < maxContacts && it.moveToNext()) {
                val name = it.getString(0)?.trim().orEmpty()
                val number = it.getString(1)?.trim().orEmpty()
                if (name.isEmpty() || number.isEmpty() || number.length > 128) continue
                contacts.put(JSONObject().put("name", name.take(160)).put("number", number))
            }
        }
        return contacts.toString().toByteArray(Charsets.UTF_8).also {
            check(it.size <= byteLimit) { "Contact import is too large." }
        }
    }

    private fun readDocument(uri: Uri, limit: Int): ByteArray {
        val input = activity.contentResolver.openInputStream(uri) ?: error("Could not open the file.")
        return input.use {
            val output = ByteArrayOutputStream()
            val buffer = ByteArray(8192)
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                check(count <= limit - output.size()) { "Import file is too large." }
                output.write(buffer, 0, count)
            }
            output.toByteArray()
        }
    }
}
