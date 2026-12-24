package com.follow.clash

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.PowerManager
import com.follow.clash.common.GlobalState
import com.follow.clash.common.registerReceiverCompat
import com.follow.clash.core.Core
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.awaitClose
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.callbackFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.plus
import java.io.File

/** Drives [spool] from the published run state; switches reach it as commands on the service channel. */
internal class UsageCollector(
    private val spool: UsageSpool,
    private val runState: StateFlow<RunState>,
    private val screenOn: Flow<Boolean>,
    private val log: (String) -> Unit,
) {
    fun start(scope: CoroutineScope) {
        scope.launch {
            var ran = false
            runState.map { it == RunState.STARTED }.distinctUntilChanged().collectLatest { running ->
                if (running) {
                    ran = true
                    screenOn.distinctUntilChanged().collectLatest { on ->
                        while (true) {
                            step(UsageSpool::collect)
                            delay(nextDelayMillis(on, System.currentTimeMillis()))
                        }
                    }
                } else if (ran) {
                    step(UsageSpool::endRun)
                }
            }
        }
    }

    private fun step(work: UsageSpool.() -> Unit) {
        runCatching { spool.work() }.onFailure { log("Unable to collect usage: $it") }
    }

    companion object {
        private const val SCREEN_ON_MILLIS = 60_000L

        private const val AFTER_SLOT_MILLIS = 1_000L

        fun nextDelayMillis(screenOn: Boolean, now: Long) =
            if (screenOn) SCREEN_ON_MILLIS else USAGE_SLOT_MILLIS - (now - AFTER_SLOT_MILLIS).mod(USAGE_SLOT_MILLIS)

        val spool: UsageSpool by lazy {
            UsageSpool(
                dir = File(GlobalState.application.noBackupFilesDir, "usage-spool"),
                source = object : UsageSource {
                    override fun take() = UsageBatch(Core.takeUsage(), System.currentTimeMillis())

                    override fun ack(id: Long) = Core.ackUsage(id)

                    override fun stop() = Core.stopUsage()
                },
            )
        }

        fun launch() {
            val application = GlobalState.application
            spool.accept(application.usageRecording)
            UsageCollector(spool, ServiceState.runState, application.screenOn(), log = GlobalState::log)
                .start(GlobalState + Dispatchers.IO)
        }

        private fun Context.screenOn(): Flow<Boolean> {
            val power = getSystemService(PowerManager::class.java)
            val changes = IntentFilter().apply {
                addAction(Intent.ACTION_SCREEN_ON)
                addAction(Intent.ACTION_SCREEN_OFF)
            }
            return callbackFlow {
                val receiver = object : BroadcastReceiver() {
                    override fun onReceive(context: Context?, intent: Intent?) {
                        trySend(Unit)
                    }
                }
                registerReceiverCompat(receiver, changes)
                trySend(Unit)
                awaitClose { unregisterReceiver(receiver) }
            }.map { power?.isInteractive ?: true }
        }
    }
}
