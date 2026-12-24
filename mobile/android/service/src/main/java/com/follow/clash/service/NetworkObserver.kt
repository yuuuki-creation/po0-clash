package com.follow.clash.service

import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.system.OsConstants
import androidx.core.content.getSystemService
import com.follow.clash.common.GlobalState
import com.follow.clash.core.Core
import com.follow.clash.core.SESSION_REOPEN_DELAY_MILLIS
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.util.concurrent.CopyOnWriteArraySet

data class PhysicalNetwork(val network: Network, val addresses: Set<String>)

data class AssignedAddress(val address: InetAddress, val prefix: Int, val temporary: Boolean)

fun dialableAddresses(linkProperties: LinkProperties): Set<String> = dialableAddresses(
    linkProperties.linkAddresses.map {
        val temporary = it.flags and OsConstants.IFA_F_TEMPORARY != 0
        AssignedAddress(it.address, it.prefixLength, temporary)
    },
)

// A temporary privacy address rotates inside a prefix that stays, so only that
// kind of IPv6 address counts by its prefix.
fun dialableAddresses(addresses: List<AssignedAddress>): Set<String> = addresses
    .filterNot { it.address.isLoopbackAddress || it.address.isLinkLocalAddress }
    .mapTo(mutableSetOf()) { (address, prefix, temporary) ->
        val bytes = address.address
        if (temporary && address is Inet6Address) {
            for (bit in prefix until bytes.size * 8) {
                bytes[bit / 8] = (bytes[bit / 8].toInt() and (0x80 shr bit % 8).inv()).toByte()
            }
        }
        "${InetAddress.getByAddress(bytes).hostAddress}/$prefix"
    }

// Outlives every service run: the Core also tests delays and updates providers
// while stopped, and a `system` nameserver has no upstream until DNS arrives here.
object NetworkObserver {

    private val connectivity by lazy {
        GlobalState.application.getSystemService<ConnectivityManager>()
    }
    private val handler by lazy {
        Handler(HandlerThread("NetworkObserve").apply { start() }.looper)
    }
    private var selected: Network? = null
    private var properties: LinkProperties? = null
    private var sentDns = listOf<String>()
    private var sentNetwork: Network? = null
    private var started = false
    private val listeners = CopyOnWriteArraySet<() -> Unit>()

    @Volatile
    var physical: PhysicalNetwork? = null
        private set

    fun addListener(listener: () -> Unit) = listeners.add(listener)

    fun removeListener(listener: () -> Unit) = listeners.remove(listener)

    private val request = NetworkRequest.Builder()
        .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
        .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
        .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_RESTRICTED)
        .build()

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            handler.post {
                if (selected != network) {
                    selected = network
                    properties = null
                    schedule()
                }
            }
        }

        override fun onLost(network: Network) {
            handler.post {
                if (selected == network) {
                    selected = null
                    properties = null
                    schedule()
                }
            }
        }

        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
            handler.post {
                if (selected == network && properties != linkProperties) {
                    properties = linkProperties
                    schedule()
                }
            }
        }
    }

    @Synchronized
    fun start() {
        if (started) return
        runCatching {
            val manager = requireNotNull(connectivity)
            // From Android P the app's default can be its own VPN. Ask for the single best underlying network.
            when {
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
                    manager.registerBestMatchingNetworkCallback(request, callback, handler)
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.P -> manager.requestNetwork(request, callback, handler)
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.O -> manager.registerDefaultNetworkCallback(callback, handler)
                else -> manager.registerDefaultNetworkCallback(callback)
            }
        }.onSuccess { started = true }
            .onFailure { error -> GlobalState.log("Unable to observe networks: $error") }
    }

    private val update = Runnable(::publish)

    private fun schedule(delay: Long = DNS_UPDATE_DELAY_MILLIS) {
        handler.removeCallbacks(update)
        handler.postDelayed(update, delay)
    }

    private fun publish() {
        val network = selected
        val link = properties ?: network?.let { connectivity?.getLinkProperties(it) }
        val next = network?.let { PhysicalNetwork(it, link?.let(::dialableAddresses).orEmpty()) }
        if (next != physical) {
            physical = next
            listeners.forEach { it() }
        }

        val dns = link?.dnsServers.orEmpty().map { it.asSocketAddressText(DNS_PORT) }.distinct()
        val changed = network != null && sentNetwork != null && network != sentNetwork
        if (dns != sentDns || changed) {
            if (!Core.updateNetwork(dns.takeIf { it != sentDns }, changed)) {
                schedule(SESSION_REOPEN_DELAY_MILLIS)
                return
            }
            sentDns = dns
        }
        if (network != null) sentNetwork = network
    }
}

private const val DNS_PORT = 53
private const val DNS_UPDATE_DELAY_MILLIS = 200L

private fun InetAddress.asSocketAddressText(port: Int): String = when (this) {
    is Inet6Address -> "[$hostAddress]:$port"
    is Inet4Address -> "$hostAddress:$port"
    else -> error("Unsupported address type: ${javaClass.name}")
}
