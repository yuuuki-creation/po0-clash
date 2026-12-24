package com.follow.clash.plugins

import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.Handler
import android.os.Looper
import com.follow.clash.common.GlobalState
import com.follow.clash.service.NetworkObserver
import com.follow.clash.service.dialableAddresses

data class NetworkLink(val network: Long, val addresses: Set<String>)

data class NetworkPath(
    val default: Long?,
    val link: NetworkLink?,
    val wifi: Boolean,
    val vpn: Boolean,
)

// Under a VPN the default network is the tunnel, which stays whatever switches underneath.
fun linkOf(vpn: Boolean, own: NetworkLink?, underlying: NetworkLink?, observed: NetworkLink?) =
    if (vpn) underlying ?: observed else own

// Android repeats the capabilities callback for signal strength and bandwidth estimates.
class NetworkReports(private val onChanged: (Map<String, Boolean>) -> Unit) {
    private var seen: Pair<NetworkPath, Boolean>? = null

    // A captive portal login changes nothing but validation, and what failed before it can pass now.
    fun offer(path: NetworkPath, validated: Boolean) {
        val previous = seen
        seen = path to validated
        if (previous?.first == path && (previous.second || !validated)) return
        onChanged(mapOf("wifi" to path.wifi, "vpn" to path.vpn))
    }

    fun reset() {
        seen = null
    }
}

// `activeNetwork` can name the previous default for seconds after the callbacks moved on.
class DefaultNetworkWatcher(
    private val connectivity: ConnectivityManager,
    onChanged: (Map<String, Boolean>) -> Unit,
) {
    private val handler = Handler(Looper.getMainLooper())
    private val reports = NetworkReports(onChanged)
    private val report = Runnable(::offer)
    private val physicalChanged: () -> Unit = { schedule() }
    private var registered = false
    private var watchingUnderlying = false

    @Volatile
    private var current: Pair<Network, NetworkCapabilities>? = null

    @Volatile
    private var own: NetworkLink? = null

    @Volatile
    private var underlying: NetworkLink? = null

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = schedule()

        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
            current = network to capabilities
            schedule()
        }

        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
            own = linkFrom(network, linkProperties)
            schedule()
        }

        override fun onLost(network: Network) {
            if (current?.first == network) current = null
            schedule()
        }
    }

    private val underlyingCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
            underlying = linkFrom(network, linkProperties)
            schedule()
        }

        override fun onLost(network: Network) {
            if (underlying?.network == network.networkHandle) underlying = null
            schedule()
        }
    }

    fun start() {
        if (registered) return
        val active = connectivity.activeNetwork
        current = active?.let { network ->
            connectivity.getNetworkCapabilities(network)?.let { network to it }
        }
        own = active?.let { network ->
            connectivity.getLinkProperties(network)?.let { linkFrom(network, it) }
        }
        runCatching { connectivity.registerDefaultNetworkCallback(callback) }
            .onSuccess { registered = true }
            .onFailure { error -> GlobalState.log("Unable to watch the default network: $error") }
        watchUnderlying()
        NetworkObserver.addListener(physicalChanged)
        handler.post(report)
    }

    fun stop() {
        NetworkObserver.removeListener(physicalChanged)
        handler.removeCallbacks(report)
        reports.reset()
        if (watchingUnderlying) {
            runCatching { connectivity.unregisterNetworkCallback(underlyingCallback) }
            watchingUnderlying = false
            underlying = null
        }
        if (!registered) return
        runCatching { connectivity.unregisterNetworkCallback(callback) }
        registered = false
    }

    // FlClash's tunnel follows the system default and the request excludes VPNs,
    // so the best match is what that tunnel runs over.
    private fun watchUnderlying() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S || watchingUnderlying) return
        val request = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .build()
        runCatching {
            connectivity.registerBestMatchingNetworkCallback(request, underlyingCallback, handler)
        }
            .onSuccess { watchingUnderlying = true }
            .onFailure { error -> GlobalState.log("Unable to watch the underlying network: $error") }
    }

    private fun linkFrom(network: Network, linkProperties: LinkProperties) = NetworkLink(
        network.networkHandle,
        dialableAddresses(linkProperties),
    )

    private fun schedule() {
        handler.removeCallbacks(report)
        handler.postDelayed(report, SETTLE_MILLIS)
    }

    private fun offer() {
        val (network, capabilities) = current ?: (null to null)
        fun has(transport: Int) = capabilities?.hasTransport(transport) == true
        val handle = network?.networkHandle
        val vpn = has(NetworkCapabilities.TRANSPORT_VPN)
        val observed = NetworkObserver.physical?.let {
            NetworkLink(it.network.networkHandle, it.addresses)
        }
        reports.offer(
            NetworkPath(
                default = handle,
                link = linkOf(vpn, own?.takeIf { it.network == handle }, underlying, observed),
                wifi = has(NetworkCapabilities.TRANSPORT_WIFI) ||
                    has(NetworkCapabilities.TRANSPORT_WIFI_AWARE),
                vpn = vpn,
            ),
            validated = capabilities?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true,
        )
    }
}

private const val SETTLE_MILLIS = 500L
