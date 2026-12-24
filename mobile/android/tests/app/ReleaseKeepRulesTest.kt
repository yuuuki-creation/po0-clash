package com.follow.clash

import com.follow.clash.models.RunObservation
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class ReleaseKeepRulesTest {
    @Test
    fun `the run reply Gson sends to Dart keeps its field names under R8`() {
        val keep = Regex("""^-keep class ([\w.]+)\.\*\* \{ \*; \}$""")
        val kept = File("proguard-rules.pro").readLines().mapNotNull { keep.find(it.trim())?.groupValues?.get(1) }
        val name = RunObservation::class.java.name

        assertTrue("$name is outside $kept", kept.any { name.startsWith("$it.") })
    }
}
