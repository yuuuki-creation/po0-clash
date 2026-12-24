package com.follow.clash.plugins

import com.follow.clash.service.AssignedAddress
import com.follow.clash.service.dialableAddresses
import java.net.InetAddress
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

class NetworkReportsTest {
    private val wifiLink = NetworkLink(1, setOf("192.168.1.2/24"))
    private val wifi = NetworkPath(default = 1, link = wifiLink, wifi = true, vpn = false)
    private val reported = mutableListOf<Map<String, Boolean>>()
    private val reports = NetworkReports(reported::add)

    private fun offer(path: NetworkPath, validated: Boolean = true) = reports.offer(path, validated)

    private fun addresses(vararg addresses: Pair<String, Int>, temporary: Boolean = false) =
        dialableAddresses(
            addresses.map { AssignedAddress(InetAddress.getByName(it.first), it.second, temporary) },
        )

    @Test
    fun `reports the first snapshot once however often the network repeats it`() {
        repeat(3) { offer(wifi) }

        assertEquals(listOf(mapOf("wifi" to true, "vpn" to false)), reported)
    }

    @Test
    fun `reports another Wi-Fi network`() {
        offer(wifi)
        offer(wifi.copy(default = 2, link = NetworkLink(2, wifiLink.addresses)))

        assertEquals(2, reported.size)
    }

    @Test
    fun `reports a switch underneath a VPN that stays up`() {
        val tunnel = wifi.copy(default = 9, vpn = true)

        offer(tunnel)
        offer(tunnel.copy(link = NetworkLink(2, setOf("10.0.0.7/24"))))

        assertEquals(2, reported.size)
    }

    @Test
    fun `reports the loss of the network once`() {
        val none = NetworkPath(default = null, link = null, wifi = false, vpn = false)

        offer(wifi)
        repeat(2) { offer(none, validated = false) }

        assertEquals(2, reported.size)
        assertEquals(mapOf("wifi" to false, "vpn" to false), reported.last())
    }

    @Test
    fun `reports the same network again after a reset`() {
        offer(wifi)
        reports.reset()
        offer(wifi)

        assertEquals(2, reported.size)
    }

    @Test
    fun `reports each time a network passes validation, not when it fails it`() {
        offer(wifi, validated = false)
        offer(wifi)
        assertEquals(2, reported.size)

        offer(wifi, validated = false)
        assertEquals(2, reported.size)

        offer(wifi)
        offer(wifi)
        assertEquals(3, reported.size)
    }

    @Test
    fun `takes the link under a VPN and the default network's own without one`() {
        val own = NetworkLink(9, setOf("172.19.0.1/30"))
        val underlying = NetworkLink(2, setOf("10.0.0.7/24"))

        assertEquals(wifiLink, linkOf(vpn = false, own = wifiLink, underlying, observed = own))
        assertEquals(underlying, linkOf(vpn = true, own, underlying, observed = wifiLink))
        assertEquals(wifiLink, linkOf(vpn = true, own, underlying = null, observed = wifiLink))
    }

    @Test
    fun `keeps an IPv6 prefix through privacy address rotation and sees it move`() {
        val before = addresses("2001:db8:1::aaaa" to 64, "fe80::1" to 64, temporary = true)

        assertEquals(before, addresses("2001:db8:1::bbbb" to 64, temporary = true))
        assertNotEquals(before, addresses("2001:db8:2::aaaa" to 64, temporary = true))
    }

    @Test
    fun `sees a stable IPv6 address replaced inside its prefix`() {
        val before = addresses("2001:db8:1::10" to 64)

        assertNotEquals(before, addresses("2001:db8:1::20" to 64))
    }

    @Test
    fun `sees an IPv4 address or mask change`() {
        val before = addresses("10.1.2.3" to 24, "127.0.0.1" to 8, "169.254.3.4" to 16)

        assertEquals(addresses("10.1.2.3" to 24), before)
        assertNotEquals(before, addresses("10.1.2.4" to 24))
        assertNotEquals(before, addresses("10.1.2.3" to 16))
    }
}
