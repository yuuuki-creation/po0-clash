package com.follow.clash.service

import android.net.LinkAddress
import android.net.LinkProperties
import android.net.Network
import android.net.Network.MOBILE
import android.net.Network.WIFI
import android.os.Looper
import android.util.Log
import com.follow.clash.common.GlobalState
import com.follow.clash.core.mobile.Mobile
import com.follow.clash.plugins.DefaultNetworkWatcher
import java.net.InetAddress
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

// Replays of the previous priority algorithm must use the handler clock for losing hints too.
internal typealias System = Looper

abstract class NetworkReplay {
    protected val connectivity = GlobalState.application
    protected val candidates get() = connectivity.candidates
    protected val wifiDns = "192.0.2.53"
    protected val mobileDns = "192.0.2.54"
    protected val reports = mutableListOf<Map<String, Boolean>>()
    private val watcher = DefaultNetworkWatcher(connectivity, reports::add)
    private var start = 0L
    private val selections = mutableListOf<String>()
    private val onSelection: () -> Unit = {
        selections += "${Looper.currentTimeMillis() - start}ms=${NetworkObserver.physical?.network}"
    }

    protected fun properties(dns: String, ip: String = "192.0.2.1") = LinkProperties(
        dnsServers = listOf(InetAddress.getByName(dns)),
        linkAddresses = listOf(LinkAddress(InetAddress.getByName(ip), 24)),
    )

    protected fun available(network: Network, dns: String) {
        candidates.onAvailable(network)
        candidates.onLinkPropertiesChanged(network, properties(dns))
    }

    protected fun checkpoint() {
        Mobile.updates.clear()
        Log.warnings.clear()
        reports.clear()
        selections.clear()
        start = Looper.currentTimeMillis()
    }

    @Before
    fun startOnWifi() {
        NetworkObserver.start()
        candidates.onLost(WIFI)
        candidates.onLost(MOBILE)
        Looper.advanceBy(2_000)
        available(WIFI, wifiDns)
        available(MOBILE, mobileDns)
        connectivity.best.onLinkPropertiesChanged(WIFI, properties(wifiDns))
        Looper.advanceBy(200)
        assertEquals(WIFI, NetworkObserver.physical?.network)
        watcher.start()
        connectivity.best.onLinkPropertiesChanged(WIFI, properties(wifiDns))
        Looper.advanceBy(500)
        assertTrue(reports.single().getValue("vpn"))
        checkpoint()
        NetworkObserver.addListener(onSelection)
    }

    @After
    fun detach() {
        NetworkObserver.removeListener(onSelection)
        watcher.stop()
        Mobile.refuseNextReset = false
    }

    protected fun moveToMobile() {
        connectivity.best.onLinkPropertiesChanged(MOBILE, properties(mobileDns))
        candidates.onLost(WIFI)
    }

    protected fun expectResets(expected: Int) {
        val calls = Mobile.updates.map { "${it.at - start}ms ${it.params} accepted=${it.accepted}" }
        val resets = Mobile.updates.count { it.accepted && it.params["interfaceChanged"]?.asBoolean == true }
        assertEquals("selected=$selections watcher=$reports network.update=$calls", expected, resets)
    }
}

class NetworkControlsTest : NetworkReplay() {
    @Test
    fun `coexisting networks and a renewed address keep wifi`() {
        candidates.onLinkPropertiesChanged(WIFI, properties(wifiDns, "192.0.2.2"))
        candidates.onLinkPropertiesChanged(MOBILE, properties(mobileDns))
        Looper.advanceBy(1_000)
        assertEquals(WIFI, NetworkObserver.physical?.network)
        assertTrue(Mobile.updates.isEmpty())
        expectResets(0)
    }

    @Test
    fun `a dns change sends one list without a full reset`() {
        repeat(3) { candidates.onLinkPropertiesChanged(WIFI, properties("192.0.2.55")) }
        Looper.advanceBy(199)
        assertTrue(Mobile.updates.isEmpty())
        Looper.advanceBy(1)
        val params = Mobile.updates.single().params
        assertEquals("192.0.2.55:53", params["dnsServers"].asJsonArray.single().asString)
        expectResets(0)
    }

    @Test
    fun `a short losing hint expires before selection`() {
        candidates.onLosing(WIFI, 100)
        Looper.advanceBy(1_000)
        assertTrue(reports.isEmpty())
        expectResets(0)
    }

    @Test
    fun `a lost wifi and real mobile handover reset once even after expiry`() {
        candidates.onLosing(WIFI, 1_000)
        Looper.advanceBy(75)
        moveToMobile()
        Looper.advanceBy(1_600)
        assertEquals(MOBILE, NetworkObserver.physical?.network)
        assertEquals(1, reports.size)
        assertEquals("$mobileDns:53", Mobile.updates.first().params["dnsServers"].asJsonArray.single().asString)
        expectResets(1)
    }
}

class NetworkResetTest : NetworkReplay() {
    @Test
    fun `a losing hint and recovery with unchanged best wifi preserve live flows`() {
        candidates.onLosing(WIFI, 1_000)
        Looper.advanceBy(199)
        assertTrue(Mobile.updates.isEmpty())
        Looper.advanceBy(1_401)
        assertEquals(WIFI, NetworkObserver.physical?.network)
        assertTrue(reports.isEmpty())
        expectResets(0)
    }

    @Test
    fun `an extra wifi candidate cannot interrupt the unchanged mobile default`() {
        moveToMobile()
        Looper.advanceBy(800)
        assertEquals(1, reports.size)
        checkpoint()
        available(WIFI, mobileDns)
        Looper.advanceBy(800)
        candidates.onLost(WIFI)
        Looper.advanceBy(800)
        assertTrue(reports.isEmpty())
        expectResets(0)
    }

    @Test
    fun `the best link moves to mobile while wifi still matches`() {
        connectivity.best.onLinkPropertiesChanged(MOBILE, properties(mobileDns))
        candidates.onLinkPropertiesChanged(MOBILE, properties(mobileDns))
        Looper.advanceBy(800)
        assertEquals(1, reports.size)
        expectResets(1)
    }

    @Test
    fun `a rejected handover reset reaches the next live session`() {
        Mobile.refuseNextReset = true
        moveToMobile()
        Looper.advanceBy(800)
        assertTrue(Log.warnings.single().contains("network.update failed"))
        val opened = Mobile.sessions
        candidates.onLinkPropertiesChanged(MOBILE, properties("192.0.2.55"))
        Looper.advanceBy(800)
        assertTrue(Mobile.sessions > opened)
        assertTrue(Mobile.updates.last().accepted)
        expectResets(1)
    }

    @Test
    fun `an uncommitted handover back to wifi never closes connections`() {
        connectivity.best.onLinkPropertiesChanged(MOBILE, properties(mobileDns))
        Looper.advanceBy(150)
        connectivity.best.onLinkPropertiesChanged(WIFI, properties(wifiDns))
        Looper.advanceBy(1_500)
        assertTrue(Mobile.updates.isEmpty())
        assertTrue(reports.isEmpty())
        expectResets(0)
    }

    @Test
    fun `a refused reset retries once the session can reopen without a new callback`() {
        Mobile.refuseNextReset = true
        moveToMobile()
        Looper.advanceBy(3_000)
        assertEquals(listOf(false, true), Mobile.updates.map { it.accepted })
        assertEquals("$mobileDns:53", Mobile.updates.last().params["dnsServers"].asJsonArray.single().asString)
        expectResets(1)
    }

    @Test
    fun `returning to the original network cancels a rejected reset`() {
        Mobile.refuseNextReset = true
        moveToMobile()
        Looper.advanceBy(250)
        assertFalse(Mobile.updates.single().accepted)
        available(WIFI, wifiDns)
        connectivity.best.onLinkPropertiesChanged(WIFI, properties(wifiDns))
        Looper.advanceBy(3_000)
        assertEquals(WIFI, NetworkObserver.physical?.network)
        expectResets(0)
    }

    @Test
    fun `late properties and loss of the old default cannot reverse a handover`() {
        connectivity.best.onLinkPropertiesChanged(MOBILE, properties(mobileDns))
        Looper.advanceBy(500)
        connectivity.primary.onLinkPropertiesChanged(WIFI, properties(wifiDns))
        connectivity.primary.onLost(WIFI)
        Looper.advanceBy(1_000)
        assertEquals(MOBILE, NetworkObserver.physical?.network)
        expectResets(1)
    }
}
