package com.follow.clash.plugins

import com.follow.clash.ServiceStateMachine
import com.follow.clash.common.Components
import com.follow.clash.common.RunId
import com.follow.clash.models.SharedState
import com.google.gson.Gson
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

internal class ServiceChannel(
    messenger: BinaryMessenger,
    private val machine: ServiceStateMachine,
    private val scope: CoroutineScope,
    private val onPluginCall: MethodChannel.MethodCallHandler,
) : MethodChannel.MethodCallHandler {
    private val channel = MethodChannel(messenger, NAME)
    private val gson = Gson()
    private val observations = EventChannel(messenger, "$NAME/observation")
    private var collector: Job? = null
    private var listener: Int? = null
    private var seen = 0
    @Volatile
    var detached = false
        private set

    init {
        channel.setMethodCallHandler(this)
        observations.setStreamHandler(object : EventChannel.StreamHandler {
            override fun onListen(arguments: Any?, events: EventChannel.EventSink) {
                if (!machine.attached(this@ServiceChannel)) return events.endOfStream()
                collector?.cancel()
                val id = arguments as Int
                listener = id
                machine.refresh()
                collector = scope.launch(Dispatchers.Main) {
                    machine.changes.collect { value ->
                        if (value == null || listener != id || !machine.attached(this@ServiceChannel)) return@collect
                        val payload = gson.toJson(value)
                        if (listener == id && machine.fresh(value) && machine.attached(this@ServiceChannel)) {
                            events.success(mapOf("listener" to id, "seen" to seen, "snapshot" to payload))
                        }
                    }
                }
            }

            override fun onCancel(arguments: Any?) {
                if (arguments == null || arguments == listener) {
                    listener = null
                    collector?.cancel()
                }
            }
        })
    }

    fun detach() {
        if (detached) return
        detached = true
        listener = null
        collector?.cancel()
        observations.setStreamHandler(null)
        machine.release(this)
        channel.setMethodCallHandler(null)
    }

    fun wake(reject: () -> Unit) {
        if (!machine.attached(this)) return reject()
        runCatching {
            channel.invokeMethod("start", null, object : MethodChannel.Result {
                override fun success(result: Any?) {
                    if (result != true) reject()
                }
                override fun error(code: String, message: String?, details: Any?) = reject()
                override fun notImplemented() = reject()
            })
        }.onFailure { reject() }
    }

    private fun MethodChannel.Result.taken(taken: Boolean) = success(if (taken) 0L else null)

    private fun stop(expected: Int?, result: MethodChannel.Result) {
        val stopped = machine.requestStop(this, expected)
        scope.launch { result.taken(stopped.await()) }
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        if (!machine.attached(this)) return result.error("DETACHED", "Service channel detached", null)
        fun revision() = call.argument<Int>("revision")!!
        when (call.method) {
            "syncState" -> syncState(call, result)
            "start", "restart", "cancel" -> run(call, result)
            "restore" -> {
                val snapshot = machine.restore(this, revision(), call.argument<Boolean>("autoRun") == true)
                scope.launch { result.success(snapshot.await()) }
            }
            "stop" -> stop(null, result)
            "rollback" -> stop(call.argument<Int>("expected")!!, result)
            "claim" -> {
                machine.claimStart(this, revision())
                result.success(0L)
            }
            "take" -> result.taken(machine.take(this, revision()))
            "pause" -> result.taken(machine.pause(this, revision(), call.argument("expected")))
            "resume" -> result.taken(machine.resume(this, revision(), call.argument("expected")))
            "setUsageRecording" -> setUsageRecording(call, result)
            "collectUsage" -> usageCall(result) {
                machine.spool.collect()
                null
            }
            "listUsage" -> usageCall(result) { machine.spool.kept() }
            "readUsage" -> usageCall(result) { machine.spool.read(call.arguments as String) }
            "dropUsage" -> usageCall(result) {
                machine.spool.discard(call.arguments as String)
                null
            }
            "clearUsage" -> usageCall(result) {
                machine.spool.clear()
                null
            }
            else -> onPluginCall.onMethodCall(call, result)
        }
        if (call.arguments is Map<*, *>) {
            val number = call.argument<Int>("revision")
            if (number != null && number > seen) {
                seen = number
                machine.refresh()
            }
        }
    }

    private fun syncState(call: MethodCall, result: MethodChannel.Result) {
        val state = runCatching {
            gson.fromJson(call.arguments as? String, SharedState::class.java)
        }.getOrNull()
        if (state == null) {
            result.success("Invalid shared state")
            return
        }
        machine.applySharedState(state)
        result.success("")
    }

    private fun run(call: MethodCall, result: MethodChannel.Result) {
        val revision = call.argument<Int>("revision")!!
        if (call.method == "restart") {
            val expected = call.argument<Int>("expected") ?: return result.taken(false)
            val run = RunId(call.argument<Number>("generation")!!.toLong(), call.argument<Number>("serial")!!.toLong())
            val restarted = machine.restart(this, revision, expected, run)
            scope.launch { result.taken(restarted.await()) }
        } else {
            val settled = machine.finish(this, revision, deliver = call.method == "start")
            scope.launch {
                settled.await()
                result.success(null)
            }
        }
    }

    private fun setUsageRecording(call: MethodCall, result: MethodChannel.Result) {
        val on = call.arguments as? Boolean
        if (on == null) {
            result.error("INVALID_ARGUMENT", "The recording switch is a boolean", null)
            return
        }
        val done = machine.spool.accept(on)
        scope.launch(Dispatchers.IO) {
            runCatching { machine.spool.applySwitches() }
            runCatching { done.await() }
                .onSuccess { result.success(null) }
                .onFailure { result.error("USAGE_SPOOL", it.message, null) }
        }
    }

    private fun usageCall(result: MethodChannel.Result, work: () -> Any?) {
        scope.launch(Dispatchers.IO) {
            runCatching(work)
                .onSuccess(result::success)
                .onFailure { result.error("USAGE_SPOOL", it.message, null) }
        }
    }

    fun reportUsageKept() {
        scope.launch(Dispatchers.Main) {
            machine.spool.written.collect { channel.invokeMethod("usageKept", null) }
        }
    }

    internal fun notifyStopped(stillCurrent: () -> Boolean) {
        scope.launch(Dispatchers.Main) {
            val (operation, control) = machine.stopReport(this@ServiceChannel, stillCurrent) ?: return@launch
            channel.invokeMethod(
                "stopped",
                mapOf("revision" to operation, "control" to control),
            )
        }
    }

    companion object {
        val NAME = "${Components.PACKAGE_NAME}/service"
    }
}
