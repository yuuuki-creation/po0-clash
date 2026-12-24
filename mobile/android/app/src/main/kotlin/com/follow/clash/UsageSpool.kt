package com.follow.clash

import com.google.gson.JsonArray
import com.google.gson.JsonObject
import com.google.gson.JsonParser
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import java.io.File

// The Core's SLOT_SECONDS.
internal const val USAGE_SLOT_MILLIS = 15 * 60_000L
private const val MERGE_BELOW = 256 * 1024

internal fun usageQuarter(now: Long) = now / USAGE_SLOT_MILLIS

internal fun canMergeUsage(unlistedQuarter: Long, quarter: Long, bytes: Long) =
    unlistedQuarter == quarter && bytes < MERGE_BELOW

internal class UsageBatch(val json: String, val takenAtMillis: Long) {
    val id = JsonParser.parseString(json).asJsonObject.get("id").asLong
}

internal interface UsageSource {
    fun take(): UsageBatch

    fun ack(id: Long)

    fun stop()
}

// The only taker on Android: a step holds [lock] from take to ack, so a reader never sees half of one.
internal class UsageSpool(
    private val dir: File,
    private val source: UsageSource,
) {
    private val lock = Any()
    private var recording = false

    private var unlisted: Unlisted? = null

    // The Core gives a batch again until an ack reaches it, by when the app may have stored it.
    private var lastKept = 0L

    private val switches = ArrayDeque<Switch>()

    // Written holding both locks, by the step that carries a switch out.
    private var enabled = false

    private val writes = MutableSharedFlow<Unit>(extraBufferCapacity = 1, onBufferOverflow = BufferOverflow.DROP_OLDEST)

    val written: SharedFlow<Unit> = writes.asSharedFlow()

    // Called on the main thread in the order the switch commands arrive, so no I/O here.
    // A switch still queued with its answer given has failed with the head: a new one replaces it
    // behind a head that may be running, so no failure is handed out twice and the queue holds two.
    fun accept(on: Boolean): Deferred<Unit> = synchronized(switches) {
        val last = switches.lastOrNull()
        when {
            last != null && last.on == on && !last.done.isCompleted -> last.done
            last == null && on == enabled -> CompletableDeferred(Unit)
            else -> {
                if (switches.size > 1 && last?.done?.isCompleted == true) switches.removeLast()
                Switch(on).also(switches::addLast).done
            }
        }
    }

    fun collect() = synchronized(lock) {
        val opened = carryOut()
        if (enabled && !opened) keepIfRoom()
    }

    fun applySwitches() {
        synchronized(lock) { carryOut() }
    }

    fun endRun() = synchronized(lock) {
        carryOut()
        if (enabled) repeat(LAST_TAKES) { keepLast() }
    }

    // Oldest first. A listed file is the app's to store and drop, so it never changes again.
    fun kept(): List<String> = synchronized(lock) {
        unlisted = null
        files().map { it.name }
    }

    fun read(name: String): String = synchronized(lock) { batchFile(name).readText() }

    fun discard(name: String) = synchronized(lock) {
        val file = batchFile(name)
        check(file.delete() || !file.exists()) { "Unable to drop $name" }
    }

    fun clear() = synchronized(lock) {
        synchronized(switches) {
            if (switches.isEmpty() && enabled) {
                enabled = false
                switches.addLast(Switch(true))
            }
        }
        stop()
        unlisted = null
        check(dir.deleteRecursively()) { "Unable to clear $dir" }
    }

    // A switch queued behind one that failed fails with it, so no one waits on it for a later step.
    private fun carryOut(): Boolean {
        var opened = false
        while (true) {
            val next = synchronized(switches) { switches.firstOrNull() } ?: return opened
            try {
                if (next.on) keepIfRoom() else close()
            } catch (error: Throwable) {
                synchronized(switches) { switches.toList() }.forEach { it.done.completeExceptionally(error) }
                throw error
            }
            opened = next.on
            synchronized(switches) {
                switches.removeFirst()
                enabled = next.on
            }
            next.done.complete(Unit)
        }
    }

    private fun close() {
        if (!recording) return
        try {
            repeat(LAST_TAKES) { keepLast() }
        } finally {
            stop()
        }
    }

    private fun stop() {
        source.stop()
        recording = false
    }

    private fun keepIfRoom() {
        val batch = take() ?: return
        if (files().size < LIMIT) keep(batch)
    }

    private fun keepLast() {
        keep(take() ?: return)
    }

    private fun take(): UsageBatch? {
        recording = true
        return source.take().takeUnless { it.id == 0L }
    }

    private fun keep(batch: UsageBatch) {
        if (batch.id != lastKept) {
            add(batch)
            lastKept = batch.id
            writes.tryEmit(Unit)
        }
        source.ack(batch.id)
    }

    private fun add(batch: UsageBatch) {
        val quarter = usageQuarter(batch.takenAtMillis)
        val open = unlisted?.takeIf { canMergeUsage(it.quarter, quarter, it.file.length()) }
        if (open != null) {
            write(open.file, merged(open.file.readText(), batch.json))
        } else {
            val file = File(dir, "${batch.id}.json")
            write(file, batch.json)
            unlisted = Unlisted(file, quarter)
        }
    }

    private fun write(file: File, batch: String) {
        check(dir.isDirectory || dir.mkdirs()) { "Unable to create $dir" }
        val temporary = File(dir, TEMPORARY)
        temporary.writeText(batch)
        check(temporary.renameTo(file)) { "Unable to keep ${file.name}" }
    }

    private fun batchFile(name: String): File {
        require(NAME.matches(name)) { "Not a kept batch: $name" }
        return File(dir, name)
    }

    private fun files(): List<File> {
        if (!dir.exists()) return emptyList()
        val kept = checkNotNull(dir.listFiles { _, name -> NAME.matches(name) }) { "Unable to list $dir" }
        return kept.sortedBy { it.name.removeSuffix(".json").toLong() }
    }

    private class Unlisted(val file: File, val quarter: Long)

    private class Switch(val on: Boolean) {
        val done = CompletableDeferred<Unit>()
    }

    private companion object {
        const val LIMIT = 2000
        const val LAST_TAKES = 2
        const val TEMPORARY = "kept.tmp"
        val NAME = Regex("""[0-9]{1,18}\.json""")
    }
}

private val BYTE_COUNTS = listOf("up", "down")

private fun merged(file: String, batch: String): String {
    val result = JsonParser.parseString(file).asJsonObject
    val added = JsonParser.parseString(batch).asJsonObject
    val sums = LinkedHashMap<JsonObject, JsonObject>()
    for (element in result.getAsJsonArray("entries") + added.getAsJsonArray("entries")) {
        val entry = element.asJsonObject
        val key = entry.deepCopy().apply { BYTE_COUNTS.forEach { remove(it) } }
        val sum = sums[key]
        if (sum == null) {
            sums[key] = entry
        } else {
            BYTE_COUNTS.forEach { sum.addProperty(it, sum[it].asLong + entry[it].asLong) }
        }
    }
    result.add("entries", JsonArray().apply { sums.values.forEach { add(it) } })
    return result.toString()
}
