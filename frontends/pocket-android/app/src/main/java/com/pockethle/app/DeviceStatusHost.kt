package com.pockethle.app

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.telephony.ServiceState
import android.telephony.SubscriptionManager
import android.telephony.TelephonyManager
import android.os.SystemClock
import org.json.JSONObject

/** Read-only snapshots. No listener, Activity reference, timer or device identifier. */
object DeviceStatusHost {
    @Volatile private var context: Context? = null
    fun initialize(ctx: Context) { context = ctx.applicationContext }
    fun permissions(): Array<String> {
        val ctx = context ?: return emptyArray()
        if (Build.VERSION.SDK_INT < 26 || !ctx.packageManager.hasSystemFeature(PackageManager.FEATURE_TELEPHONY)) return emptyArray()
        return arrayOf(Manifest.permission.READ_PHONE_STATE, Manifest.permission.ACCESS_COARSE_LOCATION)
    }
    private data class Snapshot(val status: Int, val radio: String)
    private var lastRead = Long.MIN_VALUE
    private var lastSnapshot = Snapshot(255 shl 16, "{}")

    @JvmStatic fun read(): Int = snapshot().status
    @JvmStatic fun radio(): String = snapshot().radio

    @Synchronized private fun snapshot(): Snapshot {
        val now = SystemClock.elapsedRealtime()
        if (lastRead != Long.MIN_VALUE && now - lastRead < 750) return lastSnapshot
        val sample = sample()
        lastSnapshot = sample
        lastRead = now
        return sample
    }

    fun smsReady(subscription: Int): Boolean {
        val ctx = context ?: return false
        if (airplaneStatus(ctx) != 1) return false
        val manager = ctx.getSystemService(TelephonyManager::class.java) ?: return false
        return try {
            val phone = manager.createForSubscriptionId(subscription)
            phone.simState == TelephonyManager.SIM_STATE_READY &&
                (Build.VERSION.SDK_INT < 26 || phone.serviceState?.state == ServiceState.STATE_IN_SERVICE)
        } catch (_: RuntimeException) {
            false
        }
    }

    private fun airplaneStatus(ctx: Context): Int = try {
        when (Settings.Global.getInt(ctx.contentResolver, Settings.Global.AIRPLANE_MODE_ON, -1)) {
            0 -> 1
            1 -> 2
            else -> 0
        }
    } catch (_: RuntimeException) { 0 }

    private fun sample(): Snapshot {
        val ctx = context ?: return Snapshot(255 shl 16, "{}")
        val airplane = airplaneStatus(ctx)
        val sim: Int
        var cellular = 255
        val radio = JSONObject()
        if (ctx.packageManager.hasSystemFeature(PackageManager.FEATURE_TELEPHONY)) {
            val manager = ctx.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
            val phone = if (Build.VERSION.SDK_INT >= 24) {
                val subscription = SubscriptionManager.getDefaultSubscriptionId()
                if (subscription >= 0) manager?.createForSubscriptionId(subscription) else manager
            } else manager
            sim = try { phone?.simState ?: 0 } catch (_: RuntimeException) { 0 }
            if (Build.VERSION.SDK_INT >= 26) {
                cellular = try { phone?.serviceState?.state ?: 255 } catch (_: RuntimeException) { 255 }
            }
            if (airplane != 2 && phone != null) {
                try {
                    Build.getRadioVersion()?.takeIf { it.isNotBlank() }?.let {
                        radio.put("modem_revision", it.take(128))
                    }
                } catch (_: RuntimeException) {}
                if (sim == TelephonyManager.SIM_STATE_PIN_REQUIRED || sim == TelephonyManager.SIM_STATE_PUK_REQUIRED) {
                    radio.put("pin_lock_enabled", true)
                }
                try {
                    val connected = phone.dataState == TelephonyManager.DATA_CONNECTED &&
                        phone.dataNetworkType != TelephonyManager.NETWORK_TYPE_IWLAN
                    radio.put("data_connected", connected)
                    if (connected && sim == TelephonyManager.SIM_STATE_READY && cellular == 1) {
                        cellular = 0
                    }
                } catch (_: RuntimeException) {}
                if (cellular == 0) {
                    try { radio.put("operator", phone.networkOperatorName.take(128)) } catch (_: RuntimeException) {}
                    try { radio.put("operator_code", phone.networkOperator.take(6)) } catch (_: RuntimeException) {}
                    if (Build.VERSION.SDK_INT >= 28) {
                        try {
                            phone.signalStrength?.level?.let { radio.put("signal_percent", it.coerceIn(0, 4) * 25) }
                        } catch (_: RuntimeException) {}
                    }
                }
            }
        } else { sim = 1; cellular = 3 }
        // Dummy ActiveSync stays disconnected; Wi-Fi/HTTP is projected separately.
        return Snapshot(airplane or ((sim and 255) shl 8) or ((cellular and 255) shl 16), radio.toString())
    }
}
