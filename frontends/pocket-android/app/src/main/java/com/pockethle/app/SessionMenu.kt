package com.pockethle.app

import android.app.AlertDialog
import android.widget.Toast

private enum class SessionAction(val label: String) {
    SETTINGS("Settings"), SHADERS("Shaders"), ACT_SYNC("ActSync"), EXIT("Exit emulation")
}

internal fun showSessionMenu(
    activity: GameActivity,
    currentSession: () -> Long,
    supportsActSync: Boolean,
    settings: () -> Unit,
    shaders: () -> Unit,
    stop: () -> Unit
) {
    val session = currentSession()
    val actions = SessionAction.entries.filter { supportsActSync || it != SessionAction.ACT_SYNC }
    AlertDialog.Builder(activity).setOnKeyListener(DialogMenuKeys())
        .setTitle(R.string.app_name)
        .setItems(actions.map { it.label }.toTypedArray()) { _, index ->
            if (currentSession() != session || activity.isFinishing || activity.isDestroyed) return@setItems
            when (actions[index]) {
                SessionAction.SETTINGS -> settings()
                SessionAction.SHADERS -> shaders()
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
