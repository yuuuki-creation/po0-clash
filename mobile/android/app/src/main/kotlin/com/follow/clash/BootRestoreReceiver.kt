package com.follow.clash

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Enabled only while the auto launch setting is on; the manifest keeps it disabled. */
class BootRestoreReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context?, intent: Intent?) {
        if (intent?.action != Intent.ACTION_BOOT_COMPLETED) return
        handleAsync(Intent.ACTION_BOOT_COMPLETED) { ServiceState.handleBootCompleted() }
    }
}
