package com.follow.clash

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import com.follow.clash.common.BroadcastAction
import com.follow.clash.common.BroadcastLease
import com.follow.clash.common.GlobalState
import com.follow.clash.common.action
import com.follow.clash.common.longExtra
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.launch

class ServiceBroadcastReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context?, intent: Intent?) {
        val action = intent?.action ?: return
        handleAsync(action) {
            val known = BroadcastAction.entries.firstOrNull { it.action == action } ?: return@handleAsync null
            ServiceState.handleBroadcast(known, intent::longExtra)
        }
    }
}

/** Keeps the broadcast open while [block] runs, for at most [BROADCAST_TIMEOUT_MILLIS]; the work itself goes on. */
internal fun BroadcastReceiver.handleAsync(action: String, block: () -> Deferred<Unit>?) {
    val pendingResult = goAsync()
    val lease = BroadcastLease { pendingResult.finish() }
    val timeout = Runnable {
        lease.release { GlobalState.log("Broadcast handling timed out: $action") }
    }
    mainHandler.postDelayed(timeout, BROADCAST_TIMEOUT_MILLIS)
    val submitted = runCatching(block)
    GlobalState.launch {
        try {
            submitted.getOrThrow()?.await()
        } catch (error: Exception) {
            GlobalState.log("Unable to handle service broadcast $action: $error")
        } finally {
            mainHandler.removeCallbacks(timeout)
            lease.release()
        }
    }
}

private const val BROADCAST_TIMEOUT_MILLIS = 9_000L
private val mainHandler = Handler(Looper.getMainLooper())
