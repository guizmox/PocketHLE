package com.pockethle.app

import android.Manifest
import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.telephony.SmsManager
import android.telephony.SubscriptionManager
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.appcompat.app.AlertDialog
import androidx.core.content.ContextCompat
import java.lang.ref.WeakReference
import java.util.UUID
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/** Consent and modem submission are owned by the host, outside the guest UI. */
object SmsHost {
    private const val PENDING = 0
    private const val SUBMITTED = 1
    private const val CANCELLED = 2
    private const val FAILED = 3

    private class Request(
        val id: Long,
        val activity: WeakReference<GameActivity>,
        val number: String,
        val text: String,
        val subscription: Int,
    ) {
        @Volatile var outcome = PENDING
        var dialog: AlertDialog? = null
        var unregisterReceiver: (() -> Unit)? = null
        val callbacks = mutableListOf<PendingIntent>()
    }

    private val main = Handler(Looper.getMainLooper())
    private val nextId = AtomicLong(1)
    private val current = AtomicReference<Request?>()
    @Volatile private var foreground = WeakReference<GameActivity>(null)

    fun resume(activity: GameActivity) {
        foreground = WeakReference(activity)
    }

    fun pause(activity: GameActivity) {
        if (foreground.get() === activity) foreground = WeakReference(null)
        current.get()?.takeIf { it.activity.get() === activity && it.dialog != null }?.let {
            finish(it, CANCELLED)
        }
    }

    fun start(number: String, text: String): Long {
        val activity = foreground.get() ?: return 0
        val subscription = SubscriptionManager.getDefaultSmsSubscriptionId()
        if (subscription < 0 || subscription == Int.MAX_VALUE || !DeviceStatusHost.smsReady(subscription)) return 0
        val request = Request(nextId.getAndIncrement(), WeakReference(activity), number, text, subscription)
        if (!current.compareAndSet(null, request)) return 0
        main.post { show(request) }
        return request.id
    }

    fun poll(id: Long): Int = current.get()?.takeIf { it.id == id }?.outcome ?: FAILED

    fun close(id: Long) {
        val request = current.get()?.takeIf { it.id == id } ?: return
        if (current.compareAndSet(request, null)) main.post { release(request) }
    }

    private fun show(request: Request) {
        val activity = request.activity.get()
        if (current.get() !== request || activity == null || foreground.get() !== activity ||
            activity.isFinishing || activity.isDestroyed || !activity.hasWindowFocus()
        ) {
            finish(request, CANCELLED)
            return
        }
        val density = activity.resources.displayMetrics.density
        val padding = (24 * density).toInt()
        val contents = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(padding, padding / 2, padding, 0)
            addView(TextView(activity).apply {
                setText(R.string.sms_recipient_prefix)
                append(" " + request.number)
                textDirection = android.view.View.TEXT_DIRECTION_LTR
            })
            addView(ScrollView(activity).apply {
                addView(TextView(activity).apply { text = request.text })
            }, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, (100 * density).toInt()))
            addView(TextView(activity).apply { setText(R.string.sms_carrier_charge) })
        }
        request.dialog = AlertDialog.Builder(activity)
            .setTitle(R.string.sms_confirm_title)
            .setView(contents)
            .setNegativeButton(android.R.string.cancel) { _, _ -> finish(request, CANCELLED) }
            .setPositiveButton(R.string.sms_send) { _, _ ->
                request.dialog = null
                if (ContextCompat.checkSelfPermission(activity, Manifest.permission.SEND_SMS) ==
                    PackageManager.PERMISSION_GRANTED
                ) {
                    send(request)
                } else if (current.get() === request) {
                    activity.requestSmsPermission(request.id)
                }
            }
            .setOnCancelListener { finish(request, CANCELLED) }
            .show()
    }

    fun permissionResult(id: Long, allowed: Boolean) {
        val request = current.get()?.takeIf { it.id == id } ?: return
        if (allowed) send(request) else finish(request, FAILED)
    }

    @Suppress("DEPRECATION")
    private fun send(request: Request) {
        val activity = request.activity.get()
        if (current.get() !== request || activity == null || activity.isFinishing || activity.isDestroyed ||
            SubscriptionManager.getDefaultSmsSubscriptionId() != request.subscription
        ) {
            finish(request, CANCELLED)
            return
        }
        if (!DeviceStatusHost.smsReady(request.subscription)) {
            finish(request, FAILED)
            return
        }
        val context = activity.applicationContext
        try {
            val manager = SmsManager.getSmsManagerForSubscriptionId(request.subscription)
            val parts = manager.divideMessage(request.text)
            val action = "${context.packageName}.SMS_SENT.${UUID.randomUUID()}"
            val received = mutableSetOf<Uri>()
            var allSent = true
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    val part = intent.data ?: return
                    if (current.get() !== request || intent.action != action || !received.add(part)) return
                    allSent = allSent && resultCode == Activity.RESULT_OK
                    if (received.size == parts.size) finish(request, if (allSent) SUBMITTED else FAILED)
                }
            }
            ContextCompat.registerReceiver(context, receiver, IntentFilter(action).apply {
                addDataScheme("pockethle-sms")
            }, ContextCompat.RECEIVER_NOT_EXPORTED)
            request.unregisterReceiver = { context.unregisterReceiver(receiver) }
            parts.indices.forEach { index ->
                val intent = Intent(action).setPackage(context.packageName).apply {
                    data = Uri.parse("pockethle-sms:${request.id}/$index")
                }
                request.callbacks += PendingIntent.getBroadcast(
                    context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_ONE_SHOT
                )
            }
            if (current.get() !== request) {
                release(request)
                return
            }
            if (parts.size == 1) {
                manager.sendTextMessage(request.number, null, parts[0], request.callbacks[0], null)
            } else {
                manager.sendMultipartTextMessage(request.number, null, parts, ArrayList(request.callbacks), null)
            }
        } catch (_: RuntimeException) {
            finish(request, FAILED)
        }
    }

    private fun finish(request: Request, outcome: Int) {
        request.outcome = outcome
        release(request)
    }

    private fun release(request: Request) {
        request.dialog?.dismiss()
        request.dialog = null
        request.unregisterReceiver?.let { unregister ->
            request.unregisterReceiver = null
            unregister()
        }
        request.callbacks.forEach { it.cancel() }
        request.callbacks.clear()
    }

}
