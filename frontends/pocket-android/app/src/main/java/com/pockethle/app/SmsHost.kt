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
import android.os.SystemClock
import android.telephony.SmsManager
import android.telephony.SubscriptionManager
import android.util.Log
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
    private const val TAG = "PocketHLE-SMS"
    private const val MODEM_TIMEOUT_MS = 60_000L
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
        var modemTimeout: Runnable? = null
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
        if (subscription < 0 || subscription == Int.MAX_VALUE || !DeviceStatusHost.smsReady(subscription)) {
            Log.w(TAG, "SMS unavailable: default subscription is missing or out of service")
            return 0
        }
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
        request.dialog = AlertDialog.Builder(activity).setOnKeyListener(DialogMenuKeys())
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
        if (allowed) {
            send(request)
        } else {
            Log.w(TAG, "SMS permission was denied")
            finish(request, FAILED)
        }
    }

    @Suppress("DEPRECATION")
    private fun send(request: Request) {
        val activity = request.activity.get()
        if (current.get() !== request || request.outcome != PENDING ||
            activity == null || activity.isFinishing || activity.isDestroyed
        ) {
            finish(request, CANCELLED)
            return
        }
        if (SubscriptionManager.getDefaultSmsSubscriptionId() != request.subscription) {
            Log.w(TAG, "The default SMS subscription changed before submission")
            finish(request, CANCELLED)
            return
        }
        if (!DeviceStatusHost.smsReady(request.subscription)) {
            Log.w(TAG, "The default SMS subscription went out of service before submission")
            finish(request, FAILED)
            return
        }
        val context = activity.applicationContext
        try {
            val manager = SmsManager.getSmsManagerForSubscriptionId(request.subscription)
            val parts = manager.divideMessage(request.text)
            val action = "${context.packageName}.SMS_SENT.${UUID.randomUUID()}"
            val partUris = parts.indices.map { index ->
                Uri.parse("pockethle-sms:${request.id}/$index")
            }
            val remaining = partUris.toMutableSet()
            var allSent = true
            val startedAt = SystemClock.elapsedRealtime()
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    val part = intent.data ?: return
                    if (current.get() !== request || intent.action != action || !remaining.remove(part)) return
                    if (resultCode != Activity.RESULT_OK) {
                        allSent = false
                        val elapsed = SystemClock.elapsedRealtime() - startedAt
                        Log.w(TAG, "Android SMS send result $resultCode after $elapsed ms")
                    }
                    if (remaining.isEmpty()) {
                        if (allSent) Log.d(TAG, "Android confirmed SMS submission to the network")
                        finish(request, if (allSent) SUBMITTED else FAILED)
                    }
                }
            }
            ContextCompat.registerReceiver(context, receiver, IntentFilter(action).apply {
                addDataScheme("pockethle-sms")
            }, ContextCompat.RECEIVER_NOT_EXPORTED)
            request.unregisterReceiver = { context.unregisterReceiver(receiver) }
            partUris.forEach { part ->
                val intent = Intent(action).setPackage(context.packageName).apply {
                    data = part
                }
                request.callbacks += PendingIntent.getBroadcast(
                    context, 0, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_ONE_SHOT
                )
            }
            if (current.get() !== request) {
                release(request)
                return
            }
            val timeout = Runnable {
                Log.w(TAG, "SMS send callback timed out with ${remaining.size} of ${parts.size} parts pending")
                finish(request, FAILED)
            }
            request.modemTimeout = timeout
            main.postDelayed(timeout, MODEM_TIMEOUT_MS)
            if (parts.size == 1) {
                manager.sendTextMessage(request.number, null, parts[0], request.callbacks[0], null)
            } else {
                manager.sendMultipartTextMessage(request.number, null, parts, ArrayList(request.callbacks), null)
            }
        } catch (error: RuntimeException) {
            Log.w(TAG, "Android rejected SMS submission (${error.javaClass.simpleName})")
            finish(request, FAILED)
        }
    }

    private fun finish(request: Request, outcome: Int) {
        if (request.outcome != PENDING) return
        request.outcome = outcome
        release(request)
    }

    private fun release(request: Request) {
        request.modemTimeout?.let { main.removeCallbacks(it) }
        request.modemTimeout = null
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
