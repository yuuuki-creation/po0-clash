package com.follow.clash.common

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RunIdExtrasTest {
    private val run = RunId(generation = 7, serial = 3)

    @Test
    fun `a run reads back from its own extras`() {
        assertEquals(run, runIdOf(run.extras()::get))
    }

    @Test
    fun `a broadcast missing either extra names no run`() {
        for (missing in run.extras().keys) {
            assertNull(missing, runIdOf((run.extras() - missing)::get))
        }
    }
}
