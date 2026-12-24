package com.follow.clash.common

import java.util.concurrent.CyclicBarrier
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class RunIntentArbiterTest {
    @Test
    fun `starts stopped by default`() {
        val arbiter = RunIntentArbiter()

        assertFalse(arbiter.isRunningRequested)
        assertFalse(arbiter.current().running)
    }

    @Test
    fun `request publishes the new intent`() {
        val arbiter = RunIntentArbiter()

        val token = arbiter.request(running = true)

        assertTrue(arbiter.isRunningRequested)
        assertTrue(arbiter.isCurrent(token))
        assertSame(token, arbiter.current())
    }

    @Test
    fun `each request mints a distinct token`() {
        val arbiter = RunIntentArbiter()

        val first = arbiter.request(running = true)
        val second = arbiter.request(running = true)

        assertNotSame(first, second)
        assertFalse(arbiter.isCurrent(first))
        assertTrue(arbiter.isCurrent(second))
    }

    @Test
    fun `a newer request supersedes work started for an older token`() {
        val arbiter = RunIntentArbiter()
        val start = arbiter.request(running = true)

        val stop = arbiter.request(running = false)

        assertFalse(arbiter.isCurrent(start))
        assertTrue(arbiter.isCurrent(stop))
        assertFalse(arbiter.isRunningRequested)
    }

    @Test
    fun `concurrent requests leave exactly one winning token`() {
        val arbiter = RunIntentArbiter()
        val threads = 8
        val executor = Executors.newFixedThreadPool(threads)
        val barrier = CyclicBarrier(threads)

        try {
            val tokens = (0 until threads).map { index ->
                executor.submit<RunIntentArbiter.Token> {
                    barrier.await(5, TimeUnit.SECONDS)
                    arbiter.request(running = index % 2 == 0)
                }
            }.map { it.get(5, TimeUnit.SECONDS) }

            val winners = tokens.filter(arbiter::isCurrent)
            assertEquals(1, winners.size)
            assertEquals(winners.single().running, arbiter.isRunningRequested)
        } finally {
            executor.shutdownNow()
        }
    }
}
