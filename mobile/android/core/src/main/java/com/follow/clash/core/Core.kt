package com.follow.clash.core

import android.util.Log
import com.google.gson.JsonElement
import com.google.gson.JsonObject
import com.google.gson.JsonParser
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.URI
import java.util.concurrent.CompletableFuture
import java.util.concurrent.atomic.AtomicBoolean

data class TunOptions(
    val mtu: Int,
    val address: List<String>,
    val dns: List<String>,
    val congestionController: String?,
) {
    fun params(handle: Long): Map<String, Any?> =
        buildMap {
            put("source", mapOf("kind" to "inherited", "handle" to handle))
            put("mtu", mtu)
            put("address", address)
            put("dns", dns)
            congestionController?.takeIf { it.isNotEmpty() }?.let { put("congestionController", it) }
        }
}

object Core {
    private val client by lazy {
        CoreClient(NativeCore, log = { message -> Log.w(TAG, message) })
    }

    private val releasing = AtomicBoolean()
    private val tunLock = Any()

    fun load() = NativeCore.load()

    fun forceGC() {
        if (!releasing.compareAndSet(false, true)) return
        client.callAsync("core.releaseMemory").whenComplete { _, _ -> releasing.set(false) }
    }

    fun setMitmPressure(level: Int) {
        client.send("core.setPressure", mapOf("level" to level))
    }

    /** The batch the Core holds, as the Core answered it; it comes again until acked. */
    fun takeUsage(): String = client.call("usage.take").toString()

    fun ackUsage(id: Long) {
        client.call("usage.ack", mapOf("id" to id))
    }

    /** Ends the Core's recording and drops what it holds; no Core running holds nothing. */
    fun stopUsage() = client.callIfRunning("usage.stop")

    fun updateNetwork(dns: List<String>?, interfaceChanged: Boolean): Boolean =
        client.send(
            "network.update",
            buildMap<String, Any> {
                if (dns != null) put("dnsServers", dns)
                if (interfaceChanged) put("interfaceChanged", true)
            },
        )

    // The descriptor is the Core's from the adoption on, whatever the start does.
    fun startTun(
        fd: Int,
        protect: (Int) -> Boolean,
        resolveUid: (protocol: Int, source: InetSocketAddress, target: InetSocketAddress) -> Int,
        resolvePackage: (uid: Int) -> String,
        options: TunOptions,
    ) = synchronized(tunLock) {
        NativeCore.setPlatformHost(Host(protect, resolveUid, resolvePackage))
        try {
            val handle = NativeCore.adoptFd(fd)
            check(handle != 0L) { "the core is not running" }
            client.call("tun.start", options.params(handle))
        } catch (error: Exception) {
            NativeCore.setPlatformHost(null)
            throw error
        }
    }

    fun stopTun() = synchronized(tunLock) {
        try {
            client.call("tun.stop")
        } catch (error: CoreCallException) {
            Log.w(TAG, "tun.stop failed: ${error.message}")
        } finally {
            NativeCore.setPlatformHost(null)
        }
    }

    fun startListener(): Result<Unit> = client.startEngine()

    fun stopListener() {
        try {
            if (client.engineRunning()) client.call("engine.stop")
        } catch (error: CoreCallException) {
            Log.w(TAG, "engine.stop failed: ${error.message}")
        }
    }

    fun watchTunFault(onLost: () -> Unit, onFault: (String) -> Unit): AutoCloseable =
        client.watchTunFault(onLost, onFault)

    fun watchTraffic(
        onlyProxy: Boolean,
        onLost: () -> Unit,
        onTraffic: (up: Long, down: Long) -> Unit,
    ): AutoCloseable = client.watchTraffic(onlyProxy, onLost, onTraffic)

    /** Starts the Core on its home and replays what it saved there; [callback] gets the failure, or null. */
    fun quickSetup(
        initParams: String,
        replay: String,
        trustsCa: (String) -> Boolean,
        callback: (Throwable?) -> Unit,
    ) {
        val steps: CompletableFuture<JsonElement?> =
            try {
                client.quickSetup(JsonParser.parseString(initParams), JsonParser.parseString(replay), trustsCa)
            } catch (error: Exception) {
                CompletableFuture.failedFuture(error)
            }
        steps.whenComplete { _, error -> callback(error?.let { it.cause ?: it }) }
    }

    private class Host(
        private val protect: (Int) -> Boolean,
        private val resolveUid: (Int, InetSocketAddress, InetSocketAddress) -> Int,
        private val resolvePackage: (Int) -> String,
    ) : PlatformHost {
        override fun protect(fd: Int): Boolean = runCatching { protect.invoke(fd) }.getOrDefault(false)

        override fun resolveUid(
            protocol: Int,
            source: String,
            target: String,
        ): Int =
            runCatching {
                resolveUid.invoke(protocol, socketAddress(source), socketAddress(target))
            }.getOrDefault(-1)

        override fun resolvePackage(uid: Int): String = runCatching { resolvePackage.invoke(uid) }.getOrDefault("")
    }

    private fun socketAddress(address: String): InetSocketAddress {
        val uri = URI("tcp://$address")
        val host = requireNotNull(uri.host) { "Missing host in address: $address" }
        require(uri.port >= 0) { "Missing port in address: $address" }
        return InetSocketAddress(InetAddress.getByName(host), uri.port)
    }

    private const val TAG = "FlClash"
}

// The certificate's answer completes on the Core's frame thread, and the trust check reads the device's key store.
internal fun CoreClient.quickSetup(
    init: JsonElement,
    replay: JsonElement,
    trustsCa: (String) -> Boolean,
): CompletableFuture<JsonElement?> =
    callAsync("core.init", init)
        .thenCompose { callAsync("mitm.certificate").exceptionally { null } }
        .thenApplyAsync { answer -> withTrustedCa(replay, answer, trustsCa) }
        .thenCompose { replay ->
            val source = JsonObject().apply { add("replay", replay) }
            callAsync("config.apply", JsonObject().apply { add("source", source) })
        }
