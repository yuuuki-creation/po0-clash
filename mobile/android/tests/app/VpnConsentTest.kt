package com.follow.clash.plugins

import com.follow.clash.VpnConsentRequest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

private class Answers {
    val list = mutableListOf<Boolean>()
    val request = VpnConsentRequest { list += it }
}

class VpnConsentTest {
    private var preparation: VpnPreparation? = null
    private val shown = mutableListOf<Int>()
    private val dismissed = mutableListOf<Int>()

    private val consent = VpnConsent(
        onMainThread = { it() },
        show = {
            shown += it
            preparation ?: VpnPreparation.Shown { dismissed += it }
        },
    )

    @Test
    fun `a request withdrawn before the main thread runs it shows no dialog`() {
        val withdrawn = Answers()
        withdrawn.request.settle(false)

        consent.request(withdrawn.request)

        assertEquals(emptyList<Int>(), shown)
        assertEquals(listOf(false), withdrawn.list)
    }

    @Test
    fun `a request withdrawn while its dialog is open closes the dialog`() {
        val first = Answers()
        consent.request(first.request)

        check(first.request.withdraw())
        first.request.refuse()

        assertEquals(shown, dismissed)
        assertEquals(listOf(false), first.list)
    }

    @Test
    fun `a request whose wait was cancelled closes its dialog`() {
        val first = Answers()
        consent.request(first.request)

        first.request.settle(false)

        assertEquals(shown, dismissed)
    }

    @Test
    fun `an answered dialog is not dismissed`() {
        consent.request(Answers().request)

        consent.onResult(shown.last(), true)

        assertEquals(emptyList<Int>(), dismissed)
    }

    @Test
    fun `a request that lands before the withdrawn one has closed its dialog asks at once`() {
        val first = Answers()
        val second = Answers()
        consent.request(first.request)
        check(first.request.withdraw())

        consent.request(second.request)

        assertEquals(2, shown.size)
        assertEquals(listOf(shown.first()), dismissed)

        first.request.refuse()

        assertEquals(listOf(shown.first()), dismissed)
    }

    @Test
    fun `the late result of a dismissed dialog is not the next request's answer`() {
        val first = Answers()
        val second = Answers()
        consent.request(first.request)
        first.request.settle(false)
        consent.request(second.request)

        consent.onResult(shown.first(), false)

        assertEquals(emptyList<Boolean>(), second.list)

        consent.onResult(shown.last(), true)

        assertEquals(listOf(false), first.list)
        assertEquals(listOf(true), second.list)
    }

    @Test
    fun `a result that is not a consent dialog's is left to its owner`() {
        consent.request(Answers().request)

        assertFalse(consent.onResult(VpnConsent.REQUEST_CODES.last + 1, true))
    }

    @Test
    fun `a dialog unanswered when its activity detaches is closed and its request refused`() {
        val first = Answers()
        consent.request(first.request)

        consent.close()

        assertEquals(shown, dismissed)
        assertEquals(listOf(false), first.list)
    }

    @Test
    fun `a withdrawn request that arrives late does not displace the live one`() {
        val withdrawn = Answers()
        val newest = Answers()
        withdrawn.request.settle(false)

        consent.request(newest.request)
        consent.request(withdrawn.request)
        consent.onResult(shown.last(), true)

        assertEquals(listOf(true), newest.list)
    }

    @Test
    fun `a request after the dialog was answered shows it again`() {
        consent.request(Answers().request)
        consent.onResult(shown.last(), false)

        consent.request(Answers().request)

        assertEquals(2, shown.size)
    }

    @Test
    fun `a dialog abandoned with its activity no longer holds later requests`() {
        val first = Answers()
        consent.request(first.request)
        consent.close()

        consent.request(Answers().request)

        assertEquals(listOf(false), first.list)
        assertEquals(2, shown.size)
    }

    /** One system prepare: consent granted meanwhile is a grant, not a dialog that failed to open. */
    @Test
    fun `consent the system already has is granted with a single prepare`() {
        preparation = VpnPreparation.Granted
        val request = Answers()

        consent.request(request.request)

        assertEquals(1, shown.size)
        assertEquals(listOf(true), request.list)
    }

    @Test
    fun `without an activity the request is refused`() {
        preparation = VpnPreparation.Unavailable
        val request = Answers()

        consent.request(request.request)

        assertEquals(listOf(false), request.list)
    }
}
