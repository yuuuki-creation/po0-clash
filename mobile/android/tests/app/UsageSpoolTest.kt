package com.follow.clash

import com.follow.clash.core.CoreCallException
import com.follow.clash.core.CoreClient
import com.follow.clash.core.FrameReceiver
import com.follow.clash.core.FrameTransport
import com.google.gson.JsonParser
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

private fun batch(id: Long, vararg entries: String) = """{"id":$id,"entries":[${entries.joinToString(",")}]}"""

private fun entry(host: String, up: Long, down: Long, slot: Long = 0) =
    """{"slot":$slot,"app":"app","domain":"$host","host":"$host","node":"node","direct":false,"up":$up,"down":$down}"""

internal data class Kept(val file: String, val batch: String)

internal fun UsageSpool.head(): Kept? = kept().firstOrNull()?.let { Kept(it, read(it)) }

private class Transport(
    private val open: () -> Long,
    private val send: Boolean = true,
) : FrameTransport {
    override fun open(receiver: FrameReceiver) = open()

    override fun send(session: Long, frame: ByteArray) = send

    override fun close(session: Long) = Unit
}

internal class FakeSource(vararg batches: Long) : UsageSource {
    val waiting = batches.toMutableList()
    val acked = mutableListOf<Long>()
    val moved = mutableMapOf<Long, List<String>>()
    var takenAtMillis = 0L
    var takes = 0
    var stops = 0
    var recording = false
    var failAck = false
    var onTake: () -> Unit = {}
    var onAck: (Long) -> Unit = {}
    var onStop: () -> Unit = {}

    // A Core counts from its first take on and forgets what it held when it is stopped.
    fun traffic(id: Long) {
        if (recording) waiting += id
    }

    override fun stop() {
        stops++
        recording = false
        waiting.clear()
        onStop()
    }

    override fun take(): UsageBatch {
        takes++
        recording = true
        onTake()
        val id = waiting.firstOrNull() ?: 0
        return UsageBatch(batch(id, *moved[id].orEmpty().toTypedArray()), takenAtMillis)
    }

    override fun ack(id: Long) {
        onAck(id)
        check(!failAck) { "the Core did not answer" }
        waiting.remove(id)
        acked += id
    }
}

class UsageSpoolTest {
    @get:Rule
    val folder = TemporaryFolder()

    private val dir get() = File(folder.root, "spool")

    private fun spool(source: UsageSource, dir: File = this.dir) =
        UsageSpool(dir, source).apply { accept(true) }

    private fun listedSpool(source: FakeSource) = spool(source).also { spool ->
        source.onAck = { spool.kept() }
    }

    private fun files() = dir.list()!!.sorted()

    private fun assertHolds(name: String, expected: String) =
        assertEquals(JsonParser.parseString(expected), JsonParser.parseString(File(dir, name).readText()))

    private fun fill(count: Int) {
        dir.mkdirs()
        repeat(count) { File(dir, "${it + 100}.json").writeText(batch(it + 100L)) }
    }

    private fun UsageSpool.batches(): List<String> = generateSequence { head()?.also { discard(it.file) } }
        .map { it.batch }
        .toList()

    @Test
    fun `a batch is kept before it is acked`() {
        val source = FakeSource(7)
        val spool = spool(source)
        source.onAck = { assertEquals(batch(7), spool.head()?.batch) }

        spool.collect()

        assertEquals(listOf(7L), source.acked)
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun `it says when a batch has been written, and nothing for an empty answer`() = runTest {
        val source = FakeSource()
        val spool = spool(source)
        var said = 0
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { spool.written.collect { said++ } }

        spool.collect()
        assertEquals(0, said)

        source.waiting += 7
        spool.collect()
        assertEquals(1, said)
    }

    @Test
    fun `an empty answer keeps and acks nothing`() {
        val source = FakeSource()
        val spool = spool(source)

        spool.collect()

        assertNull(spool.head())
        assertTrue(source.acked.isEmpty())
    }

    @Test
    fun `nothing is taken while the switch is off and no recording is open`() {
        val source = FakeSource(7)
        val spool = UsageSpool(dir, source)

        spool.collect()
        spool.endRun()

        assertEquals(0, source.takes)
        assertEquals(0, source.stops)
    }

    @Test
    fun `a run that ends takes twice, since the first may only answer a batch left over`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        source.traffic(7)
        source.traffic(8)
        source.takenAtMillis = USAGE_SLOT_MILLIS - 1
        source.onAck = { source.takenAtMillis = USAGE_SLOT_MILLIS }

        spool.endRun()

        assertEquals(listOf(7L, 8L), source.acked)
        assertEquals(listOf(batch(7), batch(8)), spool.batches())
        assertEquals(0, source.stops)
    }

    @Test
    fun `a recording the switch closed gives its last two and is stopped once`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        source.traffic(7)
        source.traffic(8)
        source.takenAtMillis = USAGE_SLOT_MILLIS - 1
        source.onAck = { source.takenAtMillis = USAGE_SLOT_MILLIS }
        spool.accept(false)

        spool.collect()
        spool.collect()

        assertEquals(listOf(7L, 8L), source.acked)
        assertEquals(listOf(batch(7), batch(8)), spool.batches())
        assertEquals(1, source.stops)
        assertFalse(source.recording)
        assertEquals(3, source.takes)
    }

    @Test
    fun `a recording whose last takes fail is stopped all the same`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        source.onTake = { throw CoreCallException("unavailable", "the core did not answer") }
        spool.accept(false)

        assertThrows(CoreCallException::class.java) { spool.collect() }

        assertEquals(1, source.stops)
        source.onTake = {}
        spool.collect()
        assertEquals(1, source.stops)
    }

    @Test
    fun `a step asked for during the timer's waits for it and is read only after both`() {
        val source = FakeSource(7, 8)
        val spool = listedSpool(source)
        val taking = CountDownLatch(1)
        val release = CountDownLatch(1)
        source.onTake = {
            source.onTake = {}
            taking.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        val timer = Thread { spool.collect() }.apply { start() }
        assertTrue(taking.await(10, TimeUnit.SECONDS))

        val asked = AtomicReference<List<String>>()
        val page = Thread {
            spool.collect()
            asked.set(spool.batches())
        }.apply { start() }
        page.join(200)
        assertTrue("the asked step did not wait for the timer's", page.isAlive)
        assertEquals(1, source.takes)
        release.countDown()
        timer.join(10_000)
        page.join(10_000)

        assertEquals(listOf(batch(7), batch(8)), asked.get())
        assertEquals(listOf(7L, 8L), source.acked)
    }

    @Test
    fun `closing the switch on a full spool still keeps its last two before the stop`() {
        val source = FakeSource()
        val spool = listedSpool(source)
        spool.collect()
        fill(2000)
        source.traffic(7)
        source.traffic(8)
        spool.accept(false)

        spool.collect()

        assertEquals(listOf(7L, 8L), source.acked)
        assertEquals(1, source.stops)
        assertEquals(2002, dir.list()!!.size)
    }

    @Test
    fun `closing the switch with one place left keeps both of the last two`() {
        val source = FakeSource()
        val spool = listedSpool(source)
        spool.collect()
        fill(1999)
        source.traffic(7)
        source.traffic(8)
        spool.accept(false)

        spool.collect()

        assertEquals(listOf(7L, 8L), source.acked)
        assertEquals(1, source.stops)
        assertEquals(2001, dir.list()!!.size)
    }

    @Test
    fun `a batch a full spool left with the Core is kept when the switch closes`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        fill(2000)
        source.traffic(7)
        spool.collect()
        assertEquals(listOf(7L), source.waiting)
        source.traffic(8)
        spool.accept(false)

        spool.collect()

        assertEquals(listOf(7L, 8L), source.acked)
        assertEquals(1, source.stops)
    }

    @Test
    fun `a run that ends on a full spool keeps its last two`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        fill(2000)
        source.traffic(7)
        source.traffic(8)

        spool.endRun()

        assertEquals(listOf(7L, 8L), source.acked)
        assertEquals(0, source.stops)
    }

    @Test
    fun `an off and on accepted during one step stop the Core once, and what moves while off is not kept`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        val taking = CountDownLatch(1)
        val release = CountDownLatch(1)
        source.onTake = {
            source.onTake = {}
            taking.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        val step = Thread { spool.collect() }.apply { start() }
        assertTrue(taking.await(10, TimeUnit.SECONDS))

        spool.accept(false)
        spool.accept(true)
        source.onStop = { source.traffic(9) }
        release.countDown()
        step.join(10_000)
        spool.collect()

        assertEquals(1, source.stops)
        assertTrue(source.recording)
        assertFalse(9L in source.acked)
        assertTrue(spool.batches().isEmpty())
    }

    @Test
    fun `from off, an on and off accepted before a step count what moved while on`() {
        val source = FakeSource()
        val spool = UsageSpool(dir, source)
        source.onTake = {
            source.onTake = {}
            source.traffic(7)
        }

        spool.accept(true)
        spool.accept(false)
        spool.collect()

        assertEquals(listOf(7L), source.acked)
        assertEquals(1, source.stops)
        assertFalse(source.recording)
    }

    @Test
    fun `from on, an off, on and off accepted before a step keep only what moved while on`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        source.onStop = {
            source.onStop = {}
            source.traffic(8)
            source.onTake = {
                source.onTake = {}
                source.traffic(9)
            }
        }

        spool.accept(false)
        spool.accept(true)
        spool.accept(false)
        spool.collect()

        assertEquals(listOf(9L), source.acked)
        assertEquals(2, source.stops)
        assertFalse(source.recording)
    }

    @Test
    fun `a switch is queued only when it differs from the last one queued, or from the one carried out`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()

        spool.accept(true)
        spool.accept(false)
        spool.accept(false)
        spool.accept(true)
        spool.collect()

        assertEquals(1 + 2 + 1, source.takes)
        assertEquals(1, source.stops)
        assertTrue(source.recording)
    }

    @Test
    fun `a switch dropped as a repeat answers as the one it repeats`() {
        val spool = spool(FakeSource())
        spool.collect()

        assertTrue(spool.accept(true).isCompleted)
        val off = spool.accept(false)
        assertSame(off, spool.accept(false))
        assertFalse(off.isCompleted)
        spool.collect()

        assertTrue(off.isCompleted)
        assertFalse(off.isCancelled)
    }

    @Test
    fun `a switch queued behind one that fails fails with it, and a later success leaves both failed`() {
        val source = FakeSource()
        val spool = UsageSpool(dir, source)
        source.onTake = {
            source.onTake = {}
            throw CoreCallException("unavailable", "the core did not answer")
        }
        val on = spool.accept(true)
        val off = spool.accept(false)

        assertThrows(CoreCallException::class.java) { spool.collect() }
        assertTrue(on.isCancelled)
        assertTrue(off.isCancelled)
        spool.collect()

        assertEquals(1, source.stops)
        assertTrue(on.isCancelled)
        assertTrue(off.isCancelled)
    }

    @Test
    fun `a switch whose step fails stays first and is carried out by the next step`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        source.onStop = {
            source.onStop = {}
            throw CoreCallException("unavailable", "the core did not answer")
        }
        spool.accept(false)

        assertThrows(CoreCallException::class.java) { spool.collect() }
        spool.collect()

        assertEquals(2, source.stops)
        assertFalse(source.recording)
    }

    private fun flipBehindAFailingHead(flips: Int) {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        var failing = true
        source.onStop = { if (failing) throw CoreCallException("unavailable", "the core did not answer") }
        val answers = (0 until flips).map { flip ->
            spool.accept(flip % 2 == 1).also { runCatching { spool.applySwitches() } }
        }
        failing = false
        val takes = source.takes
        val stops = source.stops

        spool.applySwitches()

        assertTrue(source.takes - takes <= 3)
        assertEquals(1, source.stops - stops)
        assertEquals(flips % 2 == 0, source.recording)
        assertTrue(answers.all { it.isCompleted })
    }

    @Test
    fun `flips behind a head that keeps failing do not pile up, and the last one ending on wins`() =
        flipBehindAFailingHead(1000)

    @Test
    fun `flips behind a head that keeps failing do not pile up, and the last one ending off wins`() =
        flipBehindAFailingHead(1001)

    @Test
    fun `a switch accepted once the Core answers again succeeds though the ones before it failed`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        var failing = true
        source.onStop = { if (failing) throw CoreCallException("unavailable", "the core did not answer") }
        spool.accept(false)
        runCatching { spool.applySwitches() }
        spool.accept(true)
        runCatching { spool.applySwitches() }
        failing = false

        val off = spool.accept(false)
        spool.applySwitches()

        assertTrue(off.isCompleted)
        assertFalse(off.isCancelled)
        assertFalse(source.recording)
    }

    @Test
    fun `a switch repeating one that failed is answered by its own step`() {
        val source = FakeSource()
        val spool = UsageSpool(dir, source)
        source.onTake = {
            source.onTake = {}
            throw CoreCallException("unavailable", "the core did not answer")
        }
        spool.accept(true)
        runCatching { spool.applySwitches() }

        val on = spool.accept(true)
        spool.applySwitches()

        assertTrue(on.isCompleted)
        assertFalse(on.isCancelled)
        assertTrue(source.recording)
    }

    @Test
    fun `the oldest comes first and a batch number is ordered as a number`() {
        val source = FakeSource(9, 10, 100)
        val spool = listedSpool(source)

        repeat(3) { spool.collect() }

        assertEquals(listOf(batch(9), batch(10), batch(100)), spool.batches())
    }

    @Test
    fun `every kept batch is listed, oldest first, and stays until it is dropped`() {
        val source = FakeSource(9, 10)
        val spool = listedSpool(source)
        repeat(2) { spool.collect() }

        assertEquals(listOf("9.json", "10.json"), spool.kept())
        assertEquals(batch(10), spool.read("10.json"))
        assertEquals(listOf("9.json", "10.json"), spool.kept())
    }

    @Test
    fun `the head stays until it is dropped and a drop takes only that one`() {
        val source = FakeSource(1, 2)
        val spool = listedSpool(source)
        repeat(2) { spool.collect() }

        val head = spool.head()!!
        assertEquals(head, spool.head())
        spool.discard(head.file)

        assertEquals(batch(2), spool.head()?.batch)
    }

    @Test
    fun `a drop that does not remove the file does not pass as one`() {
        val stuck = File(dir, "3.json").apply { mkdirs() }
        File(stuck, "child").writeText("x")
        val spool = spool(FakeSource())

        assertThrows(IllegalStateException::class.java) { spool.discard("3.json") }

        assertTrue(stuck.exists())
    }

    @Test
    fun `a read or a drop names a kept batch and nothing outside the spool`() {
        val outside = folder.newFile("outside.json")
        val spool = spool(FakeSource())

        for (name in listOf("../outside.json", outside.path, "3.json.tmp", "")) {
            assertThrows(IllegalArgumentException::class.java) { spool.discard(name) }
            assertThrows(IllegalArgumentException::class.java) { spool.read(name) }
        }

        assertTrue(outside.exists())
    }

    @Test
    fun `a batch the Core gives again is kept once`() {
        val source = FakeSource(7)
        val spool = spool(source)
        source.failAck = true

        runCatching { spool.collect() }
        source.failAck = false
        spool.collect()

        assertEquals(listOf(batch(7)), spool.batches())
        assertEquals(listOf(7L), source.acked)
    }

    @Test
    fun `a batch that cannot be kept is not acked`() {
        val blocked = folder.newFile("blocked")
        val source = FakeSource(7)
        val spool = spool(source, dir = blocked)

        runCatching { spool.collect() }

        assertTrue(source.acked.isEmpty())
    }

    @Test
    fun `a full spool still starts a new Core counting and keeps what it holds`() {
        val source = FakeSource()
        val spool = spool(source)
        fill(2000)

        spool.collect()
        assertTrue(source.recording)
        source.traffic(7)
        spool.collect()

        assertEquals(listOf(7L), source.waiting)
        assertTrue(source.acked.isEmpty())
        assertEquals(2000, dir.list()!!.size)
        assertTrue(File(dir, "100.json").exists())
        spool.discard(spool.head()!!.file)
        spool.collect()
        assertEquals(listOf(7L), source.acked)
        assertEquals(2000, dir.list()!!.size)
    }

    private val other = entry("b.test", 3, 4)
    private val later = entry("a.test", 5, 6, slot = USAGE_SLOT_MILLIS)

    private fun threeBatches() = FakeSource(7, 8, 9).apply {
        moved[7] = listOf(entry("a.test", 1, 2), other)
        moved[8] = listOf(entry("a.test", 10, 20))
        moved[9] = listOf(entry("a.test", 100, 200), later)
    }

    private fun assertMergedBatches() {
        assertEquals(listOf("7.json"), files())
        assertHolds("7.json", batch(7, entry("a.test", 111, 222), other, later))
    }

    @Test
    fun `consecutive batches merge by key and entry slot within each quarter`() {
        val source = threeBatches()
        val spool = spool(source)

        repeat(3) { spool.collect() }

        assertMergedBatches()
        assertEquals(listOf(7L, 8L, 9L), source.acked)
    }

    @Test
    fun `the quarter changes exactly at the slot boundary`() {
        val boundary = 4 * USAGE_SLOT_MILLIS
        assertEquals(3L, usageQuarter(boundary - USAGE_SLOT_MILLIS))
        assertEquals(3L, usageQuarter(boundary - 1))
        assertEquals(4L, usageQuarter(boundary))
        assertEquals(4L, usageQuarter(boundary + USAGE_SLOT_MILLIS - 1))
    }

    @Test
    fun `only a small unlisted file in the same quarter can grow`() {
        val limit = 256 * 1024L
        assertTrue(canMergeUsage(3, 3, limit - 1))
        assertFalse(canMergeUsage(3, 4, limit - 1))
        assertFalse(canMergeUsage(3, 3, limit))
        assertFalse(canMergeUsage(3, 3, limit + 1))
    }

    @Test
    fun `the next quarter starts a new file`() {
        val source = threeBatches()
        val spool = spool(source)

        spool.collect()
        source.takenAtMillis = USAGE_SLOT_MILLIS - 1
        spool.collect()
        source.takenAtMillis = USAGE_SLOT_MILLIS
        spool.collect()

        assertEquals(listOf("7.json", "9.json"), files())
        assertHolds("7.json", batch(7, entry("a.test", 11, 22), other))
        assertHolds("9.json", batch(9, entry("a.test", 100, 200), later))
        assertEquals(listOf(7L, 8L, 9L), source.acked)
    }

    @Test
    fun `a file the app has listed takes nothing more`() {
        val source = FakeSource(7, 8)
        source.moved[7] = listOf(entry("a.test", 1, 2))
        source.moved[8] = listOf(entry("a.test", 10, 20))
        val spool = spool(source)
        spool.collect()

        assertEquals(listOf("7.json"), spool.kept())
        spool.collect()

        assertEquals(listOf("7.json", "8.json"), files())
        assertHolds("7.json", batch(7, entry("a.test", 1, 2)))
        assertHolds("8.json", batch(8, entry("a.test", 10, 20)))
    }

    private fun FakeSource.addedButNotAcked(spool: UsageSpool) {
        spool.collect()
        failAck = true
        assertThrows(IllegalStateException::class.java) { spool.collect() }
        failAck = false
        assertEquals(listOf(7L), acked)
        assertEquals(8L, waiting.first())
    }

    @Test
    fun `a batch added to a file but not acked is not added again`() {
        val source = threeBatches()
        val spool = spool(source)
        source.addedButNotAcked(spool)
        val before = files().associateWith(spool::read)

        spool.collect()
        assertEquals(before, files().associateWith(spool::read))
        spool.collect()

        assertMergedBatches()
        assertEquals(listOf(7L, 8L, 9L), source.acked)
    }

    @Test
    fun `a batch added but not acked is not kept again once the app has stored the file`() {
        val source = threeBatches()
        val spool = spool(source)
        source.addedButNotAcked(spool)
        spool.kept().forEach(spool::discard)

        spool.collect()

        assertEquals(emptyList<String>(), files())
        assertEquals(listOf(7L, 8L), source.acked)
        assertEquals(listOf(9L), source.waiting)
    }

    @Test
    fun `a failed write preserves the files and the pending batch until the merge succeeds`() {
        val source = threeBatches()
        val spool = spool(source)
        spool.collect()
        assertHolds("7.json", batch(7, entry("a.test", 1, 2), other))

        for (id in 8L..9L) {
            val before = files().associateWith(spool::read)
            val blocked = File(dir, "kept.tmp")
            assertTrue(blocked.mkdir())
            assertThrows(java.io.IOException::class.java) { spool.collect() }
            assertTrue(blocked.delete())
            assertEquals(before, files().associateWith(spool::read))
            assertEquals((7L until id).toList(), source.acked)
            assertEquals(id, source.waiting.first())

            spool.collect()
            assertEquals(listOf("7.json"), files())
            if (id == 8L) assertHolds("7.json", batch(7, entry("a.test", 11, 22), other))
            assertEquals((7L..id).toList(), source.acked)
        }

        assertMergedBatches()
        assertTrue(source.waiting.isEmpty())
    }

    @Test
    fun `a new process leaves what the one before it kept, half written or whole`() {
        val first = FakeSource(7)
        first.moved[7] = listOf(entry("a.test", 1, 2))
        spool(first).collect()
        File(dir, "kept.tmp").writeText("{")
        val second = spool(FakeSource(9))

        second.collect()

        assertEquals(listOf("7.json", "9.json"), second.kept())
        assertHolds("7.json", batch(7, entry("a.test", 1, 2)))
    }

    @Test
    fun `a file that has grown large takes nothing more`() {
        val source = FakeSource(7, 8)
        source.moved[7] = listOf(entry("a".repeat(256 * 1024), 1, 2))

        val spool = spool(source)
        repeat(2) { spool.collect() }

        assertEquals(listOf("7.json", "8.json"), files())
    }

    @Test
    fun `a full spool leaves a periodic batch with the Core and still takes in the last two`() {
        val source = FakeSource().apply { takenAtMillis = USAGE_SLOT_MILLIS - 1 }
        val spool = spool(source)
        spool.collect()
        fill(1999)
        source.traffic(5000)
        spool.collect()
        source.moved[5001] = listOf(entry("a.test", 1, 2))
        source.traffic(5001)
        spool.collect()
        assertEquals(listOf(5001L), source.waiting)
        assertEquals(listOf(5000L), source.acked)
        assertEquals(2000, files().size)
        source.moved[5002] = listOf(entry("a.test", 10, 20))
        source.traffic(5002)
        spool.accept(false)

        spool.collect()

        assertEquals(listOf(5000L, 5001L, 5002L), source.acked)
        assertEquals(2000, files().size)
        assertHolds("5000.json", batch(5000, entry("a.test", 11, 22)))
    }

    @Test
    fun `after a clear the next batch starts a file`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        source.traffic(7)
        spool.collect()

        spool.clear()
        spool.collect()
        source.traffic(8)
        spool.collect()

        assertEquals(listOf("8.json"), files())
    }

    @Test
    fun `a file that cannot be read is not skipped for the next`() {
        File(dir, "7.json").mkdirs()
        File(dir, "8.json").writeText(batch(8))
        val spool = spool(FakeSource())

        assertThrows(Exception::class.java) { spool.head() }
    }

    @Test
    fun `a directory that cannot be listed is not an empty queue`() {
        val spool = spool(FakeSource(), dir = folder.newFile("not-a-directory"))

        assertThrows(IllegalStateException::class.java) { spool.head() }
    }

    @Test
    fun `a clear removes every kept file, temporary and unreadable ones too`() {
        val source = FakeSource(7)
        val spool = spool(source)
        spool.collect()
        File(dir, "kept.tmp").writeText("{")
        File(dir, "10.json").writeText("not json")

        spool.clear()
        spool.collect()
        source.traffic(8)
        spool.collect()

        assertEquals(setOf("8.json"), dir.list()!!.toSet())
    }

    @Test
    fun `a clear leaves the Core nothing from before it, taken or not`() {
        val source = FakeSource()
        val spool = spool(source)
        spool.collect()
        source.traffic(7)
        spool.collect()
        source.failAck = true
        source.traffic(8)
        runCatching { spool.collect() }
        source.failAck = false
        source.traffic(9)

        spool.clear()
        spool.collect()

        assertEquals(1, source.stops)
        assertEquals(0, source.waiting.size)
        assertNull(spool.head())
    }

    @Test
    fun `a clear without a stop deletes the files only where the Core is known not to run`() {
        fun cleared(transport: FrameTransport): Boolean {
            val source = FakeSource(7)
            val spool = spool(source)
            spool.collect()
            val client = CoreClient(transport)
            val stopping = object : UsageSource by source {
                override fun stop() = client.callIfRunning("usage.stop")
            }
            return try {
                UsageSpool(dir, stopping).clear()
                !dir.exists()
            } catch (error: CoreCallException) {
                assertEquals("unavailable", error.kind)
                assertEquals(batch(7), spool.head()?.batch)
                false
            }
        }

        assertTrue(cleared(Transport(open = { 0 })))
        assertFalse(cleared(Transport(open = { throw IllegalStateException("no reference to the receiver") })))
        assertFalse(cleared(Transport(open = { 1 }, send = false)))
    }

    @Test
    fun `a clear whose stop met a failed session removes nothing`() {
        val source = FakeSource(7)
        val spool = spool(source)
        spool.collect()
        val failing = object : UsageSource by source {
            override fun stop() = throw CoreCallException("unavailable", "the core did not greet: timed out")
        }

        assertThrows(CoreCallException::class.java) { UsageSpool(dir, failing).clear() }

        assertEquals(batch(7), spool.head()?.batch)
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class UsageCollectorTest {
    @get:Rule
    val folder = TemporaryFolder()

    private val state = MutableStateFlow(RunState.STOPPED)
    private val screen = MutableSharedFlow<Boolean>(replay = 1, extraBufferCapacity = 16).apply { tryEmit(true) }
    private val source = FakeSource()
    private var startOn = true
    private val spool by lazy { UsageSpool(File(folder.root, "spool"), source).apply { if (startOn) accept(true) } }

    private fun TestScope.startCollector() =
        UsageCollector(spool, state, screen, log = {}).start(backgroundScope)

    private fun TestScope.turnScreen(on: Boolean) {
        assertTrue(screen.tryEmit(on))
        runCurrent()
    }

    @Test
    fun `screen on waits one minute and screen off targets one second past the next quarter`() {
        val now = 4 * QUARTER + 12 * MINUTE
        assertEquals(MINUTE, UsageCollector.nextDelayMillis(true, now))
        assertEquals(3 * MINUTE + SECOND, UsageCollector.nextDelayMillis(false, now))
        val target = QUARTER + SECOND
        assertEquals(MINUTE, UsageCollector.nextDelayMillis(true, target - 1))
        assertEquals(1L, UsageCollector.nextDelayMillis(false, target - 1))
        assertEquals(QUARTER, UsageCollector.nextDelayMillis(false, target))
        assertEquals(QUARTER - 1, UsageCollector.nextDelayMillis(false, target + 1))
    }

    @Test
    fun `with the screen off it takes at once when a run comes up, repeats, and takes twice as it ends`() = runTest {
        turnScreen(false)
        startCollector()
        advanceTimeBy(5 * MINUTE)
        assertEquals(0, source.takes)

        state.value = RunState.STARTED
        runCurrent()
        assertEquals(1, source.takes)
        val third = CompletableDeferred<Unit>()
        source.onTake = { if (source.takes == 3) third.complete(Unit) }
        third.await()
        assertEquals(3, source.takes)

        state.value = RunState.STOPPING
        advanceTimeBy(1)
        state.value = RunState.STOPPED
        advanceTimeBy(QUARTER)
        assertEquals(5, source.takes)
    }

    @Test
    fun `with the screen on it takes every minute`() = runTest {
        state.value = RunState.STARTED
        startCollector()
        runCurrent()
        assertEquals(1, source.takes)

        advanceTimeBy(MINUTE)
        assertEquals(1, source.takes)
        advanceTimeBy(1)
        assertEquals(2, source.takes)
        advanceTimeBy(30 * MINUTE)
        assertEquals(32, source.takes)
    }

    @Test
    fun `the screen going off takes at once and keeps collecting`() = runTest {
        state.value = RunState.STARTED
        startCollector()
        advanceTimeBy(30 * SECOND)
        assertEquals(1, source.takes)

        turnScreen(false)
        assertEquals(2, source.takes)

        val next = CompletableDeferred<Unit>()
        source.onTake = { next.complete(Unit) }
        next.await()
        assertEquals(3, source.takes)
    }

    @Test
    fun `a screen turned off and on again and again leaves one loop`() = runTest {
        state.value = RunState.STARTED
        startCollector()
        runCurrent()

        repeat(5) {
            turnScreen(false)
            turnScreen(true)
            advanceTimeBy(SECOND)
        }
        assertEquals(11, source.takes)

        advanceTimeBy(10 * MINUTE)
        assertEquals(21, source.takes)

        turnScreen(false)
        assertEquals(22, source.takes)
    }

    @Test
    fun `a run starts with the latest screen state and listens only while running`() = runTest {
        startCollector()
        turnScreen(false)
        assertEquals(0, screen.subscriptionCount.value)

        state.value = RunState.STARTED
        runCurrent()
        assertEquals(1, screen.subscriptionCount.value)
        assertEquals(1, source.takes)
        turnScreen(true)
        assertEquals(2, source.takes)

        state.value = RunState.STOPPED
        runCurrent()
        assertEquals(0, screen.subscriptionCount.value)
    }

    @Test
    fun `a screen change during the first take is processed after it`() = runTest {
        source.onTake = { if (source.takes == 1) check(screen.tryEmit(false)) }
        state.value = RunState.STARTED
        startCollector()
        runCurrent()

        assertEquals(2, source.takes)
        turnScreen(true)
        assertEquals(3, source.takes)
    }

    @Test
    fun `a screen state reported again changes nothing`() = runTest {
        state.value = RunState.STARTED
        startCollector()
        advanceTimeBy(30 * SECOND)

        turnScreen(true)
        assertEquals(1, source.takes)

        advanceTimeBy(30 * SECOND + 1)
        assertEquals(2, source.takes)
    }

    @Test
    fun `once a run has ended the screen takes nothing more`() = runTest {
        state.value = RunState.STARTED
        startCollector()
        runCurrent()

        state.value = RunState.STOPPED
        runCurrent()
        assertEquals(3, source.takes)

        turnScreen(false)
        advanceTimeBy(QUARTER)
        turnScreen(true)
        advanceTimeBy(QUARTER)

        assertEquals(3, source.takes)
    }

    @Test
    fun `a run that ends during the take for a screen change ends after it`() = runTest {
        state.value = RunState.STARTED
        startCollector()
        runCurrent()
        val order = mutableListOf<String>()
        source.onTake = {
            order += "take"
            if (order.size == 1) state.value = RunState.STOPPED
        }
        source.onAck = { order += "ack $it" }
        source.waiting += listOf(7L, 8L, 9L)

        turnScreen(false)
        advanceTimeBy(QUARTER)

        assertEquals(listOf("take", "ack 7", "take", "ack 8", "take", "ack 9"), order)
    }

    @Test
    fun `a run already up when it starts takes at once too`() = runTest {
        state.value = RunState.STARTED

        startCollector()
        runCurrent()

        assertEquals(1, source.takes)
    }

    @Test
    fun `it takes nothing while the switch is off`() = runTest {
        startOn = false
        startCollector()

        state.value = RunState.STARTED
        advanceTimeBy(2 * QUARTER)
        state.value = RunState.STOPPED
        advanceTimeBy(MINUTE)

        assertEquals(0, source.takes)
    }

    private companion object {
        const val SECOND = 1_000L
        const val MINUTE = 60 * SECOND
        const val QUARTER = 15 * MINUTE
    }
}
