package com.follow.clash

import com.follow.clash.common.AccessControlMode
import com.follow.clash.common.BroadcastAction
import com.follow.clash.common.RunId
import com.follow.clash.common.extras
import com.follow.clash.core.CoreCallException
import com.follow.clash.models.SharedState
import com.follow.clash.models.StoredState
import com.follow.clash.plugins.ServiceChannel
import com.follow.clash.plugins.VpnConsent
import com.follow.clash.plugins.VpnPreparation
import com.follow.clash.service.ManagedRuns
import com.follow.clash.service.ManagedService
import com.follow.clash.service.RunResources
import com.follow.clash.service.Tunnel
import com.follow.clash.service.models.AccessControlProps
import com.follow.clash.service.models.NotificationParams
import com.follow.clash.service.models.VpnOptions
import com.google.gson.Gson
import com.google.gson.JsonObject
import com.google.gson.JsonParser
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.FlutterException
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.StandardMethodCodec
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.ByteBuffer
import java.util.WeakHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.coroutines.CoroutineContext
import kotlin.io.path.createTempDirectory

private fun vpnOptions(enable: Boolean = true) = VpnOptions(
    enable = enable,
    port = 7890,
    ipv6 = false,
    dnsHijacking = false,
    accessControlProps = AccessControlProps(
        enable = false,
        mode = AccessControlMode.ACCEPT_SELECTED,
        acceptList = emptyList(),
        rejectList = emptyList(),
    ),
    allowBypass = false,
    systemProxy = true,
    bypassDomain = emptyList(),
    routeAddress = emptyList(),
)

private fun configuredState(enable: Boolean = true) = SharedState(vpnOptions = vpnOptions(enable))

private fun legacySetup(group: String) = JsonParser.parseString("""{"selection":{"G":"$group"}}""").asJsonObject

private class FakeApp(
    private val notificationGranted: Boolean = true,
    private val localNetworkGranted: Boolean = true,
    private val vpnGranted: Boolean = true,
    private val holdVpnPreparation: Boolean = false,
) : AppGateway {
    var beforeVpnPrepared: (() -> Unit)? = null
    var notifications = 0
    var localNetworkRequests = 0
    var held: VpnConsentRequest? = null

    override fun requestNotificationPermission(callback: (Boolean) -> Unit) {
        notifications++
        callback(notificationGranted)
    }

    override fun requestLocalNetworkPermission(callback: (Boolean) -> Unit) {
        localNetworkRequests++
        callback(localNetworkGranted)
    }

    override fun prepareVpn(request: VpnConsentRequest) {
        beforeVpnPrepared?.invoke()
        if (holdVpnPreparation) {
            held = request
            return
        }
        request.settle(vpnGranted)
    }
}

/** The app bridge's main thread: posts wait in [queue], and the production [VpnConsent] decides. */
private class MainThreadApp : AppGateway {
    val queue = ArrayDeque<() -> Unit>()
    var dialogs = 0
    var dismissed = 0
    var requestCode = 0
    val consent = VpnConsent(
        onMainThread = { it() },
        show = {
            requestCode = it
            dialogs++
            VpnPreparation.Shown { dismissed++ }
        },
    )

    override fun requestNotificationPermission(callback: (Boolean) -> Unit) = callback(true)

    override fun requestLocalNetworkPermission(callback: (Boolean) -> Unit) = callback(true)

    override fun prepareVpn(request: VpnConsentRequest) {
        queue.addLast { consent.request(request) }
    }

    fun runPosted() {
        while (queue.isNotEmpty()) queue.removeFirst()()
    }
}

/** The service end of a run: the production [ManagedRuns]; only the descriptor and Core are fake. */
private class FakeService : ManagedService, RunResources {
    private val runs = ManagedRuns(this)
    var starts = 0
    var stops = 0
    var failStart = false
    var lastOptions: VpnOptions? = null
    var beforeStart: (() -> Unit)? = null
    var beforeStop: (() -> Unit)? = null
    var afterTunnelOpened: (() -> Unit)? = null
    var modulesUp = 0
    var attached = 0
    var discarded = 0
    var detached = 0

    val tunnelsHeld: Int
        get() = attached - detached

    override fun start(run: RunId, options: VpnOptions, admitted: () -> Boolean) {
        starts++
        lastOptions = options
        beforeStart?.invoke()
        check(!failStart) { "The service refused to start" }
        runs.start(run, options, admitted)
    }

    override fun holds(run: RunId): Boolean = runs.holds(run)

    override fun stop() {
        stops++
        beforeStop?.invoke()
        runs.end()
    }

    /** What VpnService.onRevoke does before its broadcast. */
    fun revoke(): RunId? = runs.end()

    override fun startModules() {
        modulesUp++
    }

    override fun stopModules() {
        modulesUp--
    }

    override fun openTunnel(options: VpnOptions): Tunnel? {
        if (!options.enable) return null
        afterTunnelOpened?.invoke()
        return object : Tunnel {
            override fun attach() {
                attached++
            }

            override fun discard() {
                discarded++
            }

            override fun detach() {
                detached++
            }
        }
    }
}

/** Binding and the Core's listener, the only part of [ServiceRunner] that needs Android. */
private class FakeSystem(private val service: FakeService) : ServiceSystem {
    var binds = 0
    var unbinds = 0
    var stopServicesCalls = 0
    var listenerStarts = 0
    var listenerStops = 0
    var beforeConnect: (suspend () -> Unit)? = null
    var beforeCommit: (() -> Unit)? = null
    var beforeStopServices: (() -> Unit)? = null
    var beforeStopListener: (() -> Unit)? = null
    private val bindings = mutableListOf<FakeBinding>()

    override suspend fun bind(mode: ServiceMode, onLost: (String) -> Unit): ServiceBinding {
        binds++
        return FakeBinding(onLost).also { bindings += it }
    }

    fun lose(binding: Int = bindings.lastIndex) = bindings[binding].lose()

    /** Android connects the same connection again after a disconnect. */
    fun reconnect() = bindings.last().reconnect()

    override fun stopServices() {
        stopServicesCalls++
        beforeStopServices?.invoke()
    }

    override fun startListener(): Result<Unit> {
        listenerStarts++
        beforeCommit?.invoke()
        return Result.success(Unit)
    }

    override fun stopListener() {
        beforeStopListener?.invoke()
        listenerStops++
    }

    private inner class FakeBinding(private val onLost: (String) -> Unit) : ServiceBinding {
        private var lost = false

        override suspend fun service(): ManagedService {
            beforeConnect?.invoke()
            check(!lost) { "Service disconnected" }
            return service
        }

        override fun connectedService(): ManagedService? = service.takeUnless { lost }

        override fun unbind() {
            unbinds++
        }

        fun lose() {
            lost = true
            onLost("Service disconnected")
        }

        fun reconnect() {
            lost = false
        }
    }
}

private class QueuedMain : CoroutineDispatcher() {
    private val queue = ArrayDeque<Runnable>()
    val pending get() = queue.size

    override fun dispatch(context: CoroutineContext, block: Runnable) {
        queue.addLast(block)
    }

    fun runNewest() = queue.removeLast().run()

    fun drain() {
        while (queue.isNotEmpty()) queue.removeFirst().run()
    }
}

private class ServiceWire : BinaryMessenger {
    private val codec = StandardMethodCodec.INSTANCE
    var handler: BinaryMessenger.BinaryMessageHandler? = null
    var observationHandler: BinaryMessenger.BinaryMessageHandler? = null
    val observations = mutableListOf<Map<*, *>>()
    val outbound = mutableListOf<MethodCall>()
    val replies = mutableListOf<BinaryMessenger.BinaryReply>()

    fun answer(value: Boolean?, index: Int = 0, error: Boolean = false) {
        val envelope = when {
            error -> codec.encodeErrorEnvelope("error", "failed", null)
            value == null -> null
            else -> codec.encodeSuccessEnvelope(value)
        }
        replies[index].reply(envelope?.apply { flip() })
    }

    fun listen(id: Int) {
        val message = codec.encodeMethodCall(MethodCall("listen", id)).apply { flip() }
        requireNotNull(observationHandler).onMessage(message) { envelope ->
            codec.decodeEnvelope(requireNotNull(envelope).apply { flip() })
        }
    }

    fun snapshot() = JsonParser.parseString(observations.last()["snapshot"] as String).asJsonObject

    fun call(method: String, arguments: Any?): CompletableDeferred<Any?> {
        val reply = CompletableDeferred<Any?>()
        val message = codec.encodeMethodCall(MethodCall(method, arguments)).apply { flip() }
        requireNotNull(handler).onMessage(message) { envelope ->
            runCatching { codec.decodeEnvelope(requireNotNull(envelope).apply { flip() }) }
                .fold(reply::complete, reply::completeExceptionally)
        }
        return reply
    }

    override fun setMessageHandler(channel: String, handler: BinaryMessenger.BinaryMessageHandler?) {
        if (channel == "${ServiceChannel.NAME}/observation") {
            observationHandler = handler
            return
        }
        assertEquals(ServiceChannel.NAME, channel)
        this.handler = handler
    }

    override fun send(channel: String, message: ByteBuffer?) {
        send(channel, message, null)
    }

    override fun send(channel: String, message: ByteBuffer?, callback: BinaryMessenger.BinaryReply?) {
        if (channel == "${ServiceChannel.NAME}/observation") {
            observations += codec.decodeEnvelope(requireNotNull(message).apply { flip() }) as Map<*, *>
            return
        }
        assertEquals(ServiceChannel.NAME, channel)
        if (callback != null) replies += callback
        outbound += codec.decodeMethodCall(requireNotNull(message).apply { flip() })
    }
}

private class FakeHost(
    override val scope: CoroutineScope,
) : ServiceStateHost {
    var storedSharedState = configuredState()
    var storedLegacySetup: JsonObject? = null
    var loadFailure: Exception? = null
    var setupResult: Result<Unit> = Result.success(Unit)
    var secrets = PlatformSecrets(secret = "", hostCredential = "")
    var vpnPermissionGranted = true
    var channel: ServiceChannel? = null
    var app: AppGateway? = null
    var duringSetup: (suspend () -> Unit)? = null
    var onApp: ((call: Int) -> Unit)? = null
    private var appCalls = 0

    val toasts = mutableListOf<String>()
    val logs = mutableListOf<String>()
    val notificationParams = mutableListOf<NotificationParams>()
    val mitm = mutableListOf<Boolean>()
    val source = FakeSource()
    override val spool = UsageSpool(createTempDirectory("spool").toFile(), source)
    var setupCalls = 0
    val stoppedNotifications: Int
        get() = deliveredStops.size
    val deliveredStops = mutableListOf<Int>()
    val commands by lazy { ServiceChannel(ServiceWire(), machine, scope) { _, _ -> } }
    var deferStopDelivery = false
    var stopDelivery: ((() -> Boolean) -> Unit)? = null
    private val mainQueue = ArrayDeque<() -> Unit>()
    var lastInitParams: String? = null
    var lastReplay: String? = null

    val service = FakeService()
    val system = FakeSystem(service)
    val machine by lazy { ServiceStateMachine(this).also { owners[it] = this } }

    override val runner = ServiceRunner(
        system = system,
        log = { logs += it },
        onLost = { stillBound, release -> machine.handleBindingLost(stillBound, release) },
    )
    override val homeDirPath = "/data/user/0/com.follow.clash/files"
    override val sdkInt = 34

    val runtime: ServiceRuntime?
        get() = machine.runtime

    val satisfiedBy: RunRequest
        get() = requireNotNull(runtime?.satisfiedBy)

    val startCalls: Int
        get() = service.starts

    /** Each stop of the runner ends with stopping the services the system may have started. */
    val stopCalls: Int
        get() = system.stopServicesCalls

    override fun log(message: String) {
        logs += message
    }

    override fun showToast(message: String) {
        toasts += message
    }

    override fun updateNotificationParams(params: NotificationParams) {
        notificationParams += params
    }

    override fun updateMitm(enabled: Boolean) {
        mitm += enabled
    }

    override fun loadStoredState(): StoredState {
        loadFailure?.let { throw it }
        return StoredState(storedSharedState, storedLegacySetup)
    }

    override fun isVpnPermissionGranted(): Boolean = vpnPermissionGranted

    override fun channel() = channel

    override fun app(): AppGateway? {
        onApp?.invoke(++appCalls)
        return app
    }

    fun drainMainQueue() {
        while (mainQueue.isNotEmpty()) {
            mainQueue.removeFirst().invoke()
        }
    }

    override fun notifyStopped(stillCurrent: () -> Boolean) {
        stopDelivery?.let {
            it(stillCurrent)
            return
        }
        val deliver: () -> Unit = {
            if (stillCurrent()) {
                deliveredStops += machine.revision(commands) ?: 0
            }
        }
        if (deferStopDelivery) mainQueue.addLast(deliver) else deliver()
    }

    override fun platformSecrets() = secrets

    override suspend fun quickSetup(initParams: String, replay: String): Result<Unit> {
        setupCalls++
        lastInitParams = initParams
        lastReplay = replay
        duringSetup?.invoke()
        return setupResult
    }
}

private val owners = WeakHashMap<ServiceStateMachine, FakeHost>()

private fun ServiceStateMachine.requestStart(
    options: VpnOptions,
    revision: Int = 1,
): Deferred<Unit> {
    val channel = owners.getValue(this).commands
    claimStart(channel, revision)
    sync((synced[this] ?: SharedState()).copy(vpnOptions = options))
    return finish(channel, revision, deliver = true)
}

private fun ServiceStateMachine.requestRestart(options: VpnOptions): Deferred<Boolean> {
    val host = owners.getValue(this)
    sync((synced[this] ?: SharedState()).copy(vpnOptions = options))
    return restart(host.commands, 2, 1, requireNotNull(host.runtime).run)
}

private fun ServiceStateMachine.requestStop() = requestStop(owners.getValue(this).commands, null)

private fun ServiceStateMachine.awaitRunTime() =
    restore(owners.getValue(this).commands, 7, false).getCompleted() ?: 0L

/** Flutter syncs the options a run is to use before the command that establishes it. */
private val synced = WeakHashMap<ServiceStateMachine, SharedState>()

private fun ServiceStateMachine.sync(state: SharedState) {
    synced[this] = state
    applySharedState(state)
}

private fun ServiceStateMachine.startAsFlutter(): Deferred<Unit> =
    requestStart(synced[this]?.vpnOptions ?: vpnOptions())

private fun ServiceStateMachine.restartAsFlutter(): Deferred<Boolean> =
    requestRestart(synced[this]?.vpnOptions ?: vpnOptions())

/** The broadcast VpnService.onRevoke sends, through the extras its intent carries. */
private suspend fun ServiceStateMachine.deliverRevoke(run: RunId) =
    handleBroadcast(BroadcastAction.VPN_REVOKED, run.extras()::get).await()

/** The broadcast VpnService.onStartCommand sends when the system starts it on its own. */
private suspend fun ServiceStateMachine.deliverSystemStart() =
    handleBroadcast(BroadcastAction.VPN_START_REQUESTED) { null }.await()

private fun TestScope.recordStates(machine: ServiceStateMachine, skipCurrent: Boolean = false) =
    mutableListOf<RunState>().also { states ->
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
            val flow = if (skipCurrent) machine.runState.drop(1) else machine.runState
            flow.toList(states)
        }
    }

/** Runs [block] on its own coroutine at once, as a callback on another thread would start it. */
private fun TestScope.eagerly(block: suspend () -> Unit) {
    backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) { block() }
}

@OptIn(ExperimentalCoroutinesApi::class)
class ServiceStateMachineTest {

    @Test
    fun `initParams spells the keys of core init`() {
        val json = ServiceStateMachine.initParams("/files", 34)

        assertEquals("""{"home":"/files","sdkInt":34}""", json)
    }

    @Test
    fun `notification params come straight off the shared state`() {
        val params = ServiceStateMachine.notificationParams(
            SharedState(
                currentProfileName = "Work",
                stopText = "Disconnect",
                onlyStatisticsProxy = true,
            ),
        )

        assertEquals(NotificationParams("Work", "Disconnect", true), params)
    }

    @Test
    fun `notification params carry the stop action switch`() {
        val params = ServiceStateMachine.notificationParams(
            SharedState(showStopAction = false),
        )

        assertEquals(false, params.showStopAction)
    }

    @Test
    fun `a synced shared state hands the service its MITM switch`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine

        machine.sync(configuredState().copy(mitm = true))
        machine.sync(configuredState())

        assertEquals(listOf(true, false), host.mitm)
    }

    @Test
    fun `the run time is reported only while a run is both requested and up`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())

        assertEquals(0L, machine.awaitRunTime())

        machine.startAsFlutter().await()
        assertTrue(machine.awaitRunTime() > 0L)

        machine.requestStop().await()
        assertEquals(0L, machine.awaitRunTime())
    }

    @Test
    fun `a stop request reads as STOPPING until the service is down`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        val stop = machine.requestStop()

        assertEquals(RunState.STOPPING, machine.runState.value)
        assertEquals(0L, machine.awaitRunTime())
        assertTrue(stop.await())
        assertEquals(RunState.STOPPED, machine.runState.value)
    }

    @Test
    fun `a start request drives the service to STARTED`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())

        machine.startAsFlutter().await()
        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(1, host.startCalls)
    }

    @Test
    fun `a start that the service refuses settles back to STOPPED`() = runTest {
        val host = FakeHost(backgroundScope)
        host.service.failStart = true
        val machine = host.machine
        machine.sync(configuredState())

        machine.startAsFlutter().await()
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertFalse(machine.isRunRequested)
        assertEquals(1, host.stoppedNotifications)
        assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
    }

    @Test
    fun `a denied notification permission cancels the start`() = runTest {
        val host = FakeHost(backgroundScope)
        host.app = FakeApp(notificationGranted = false)
        val machine = host.machine
        machine.sync(configuredState())

        machine.startAsFlutter().await()
        assertEquals(0, host.startCalls)
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stoppedNotifications)
    }

    @Test
    fun `a start repeated on a settled run asks for nothing and keeps the service`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val token = host.satisfiedBy
        val app = FakeApp(notificationGranted = false)
        host.app = app

        machine.startAsFlutter().await()

        assertFalse(host.satisfiedBy === token)
        assertEquals(0, app.localNetworkRequests)
        assertEquals(1, host.startCalls)
        assertEquals(0, host.stopCalls)
        assertEquals(RunState.STARTED, machine.runState.value)
    }

    @Test
    fun `a start that changes the service kind is refused down to STOPPED`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState(enable = false))
        machine.startAsFlutter().await()
        machine.sync(configuredState(enable = true))
        host.app = FakeApp(vpnGranted = false)

        machine.startAsFlutter().await()

        assertEquals(1, host.stopCalls)
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertFalse(machine.isRunRequested)
    }

    @Test
    fun `a denied vpn permission cancels the start`() = runTest {
        val host = FakeHost(backgroundScope)
        host.app = FakeApp(vpnGranted = false)
        val machine = host.machine
        machine.sync(configuredState())

        machine.startAsFlutter().await()
        assertEquals(0, host.startCalls)
        assertEquals(1, host.stoppedNotifications)
        assertEquals(ServiceFailure.VpnPermission.code, machine.changes.value!!.failure)
    }

    /** Flutter opened the Core's listeners before asking, and may be gone before it hears back. */
    @Test
    fun `a start refused before any service came up closes the core without passing STOPPING`() =
        runTest {
            val host = FakeHost(backgroundScope)
            host.app = FakeApp(vpnGranted = false)
            val machine = host.machine
            machine.sync(configuredState())
            val states = mutableListOf<RunState>()
            backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
                machine.runState.toList(states)
            }

            machine.startAsFlutter().await()
            testScheduler.runCurrent()

            assertEquals(1, host.stopCalls)
            assertFalse(states.contains(RunState.STOPPING))
            assertEquals(RunState.STOPPED, machine.runState.value)
        }

    /**
     * Without a foreground app there is nobody to show the system consent dialog, so the machine
     * has to explain the refusal itself.
     */
    @Test
    fun `a missing vpn permission is reported when no app is attached`() = runTest {
        val host = FakeHost(backgroundScope)
        host.vpnPermissionGranted = false
        val machine = host.machine
        machine.sync(configuredState())

        machine.startAsFlutter().await()
        host.assertDown()
        assertTrue(host.toasts.contains(VPN_PERMISSION_MESSAGE))
    }

    @Test
    fun `a proxy-only start does not need the vpn permission`() = runTest {
        val host = FakeHost(backgroundScope)
        host.vpnPermissionGranted = false
        val machine = host.machine
        machine.sync(configuredState(enable = false))

        machine.startAsFlutter().await()
        assertEquals(1, host.startCalls)
    }

    @Test
    fun `the local network prompt is asked once and never blocks the start`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = FakeApp(localNetworkGranted = false)
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())

        machine.startAsFlutter().await()
        assertEquals(1, app.localNetworkRequests)
        assertEquals(1, host.startCalls)
    }

    @Test
    fun `a stop request drives the service to STOPPED`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        assertTrue(machine.requestStop().await())
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stopCalls)
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `stopping an already stopped service touches nothing`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine

        assertTrue(machine.requestStop().await())
        assertEquals(0, host.stopCalls)
    }

    @Test
    fun `a stop that lands mid-preparation keeps the service stopped`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        val app = FakeApp()
        host.app = app
        app.beforeVpnPrepared = { machine.requestStop() }

        machine.startAsFlutter().await()
        assertEquals(0, host.startCalls)
        assertEquals(RunState.STOPPED, machine.runState.value)
    }

    @Test
    fun `a stop overtaking the service call leaves no run or failure report`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        host.service.beforeStart = { machine.requestStop() }

        machine.startAsFlutter().await()
        host.assertDown()
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `a lost binding clears the state for the request its run served`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        host.system.lose()
        testScheduler.runCurrent()

        assertEquals(RunState.STOPPED, machine.runState.value)
        assertFalse(machine.isRunRequested)
        assertEquals(1, host.stoppedNotifications)
        assertEquals(host.system.binds, host.system.unbinds)
    }

    /** Barrier: the restart waits on the consent dialog when the old run's binding is lost. */
    @Test
    fun `a lost binding never offers STOPPED while a newer start is on its way`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val app = FakeApp(holdVpnPreparation = true)
        host.app = app
        val states = recordStates(machine, skipCurrent = true)

        val restart = machine.restartAsFlutter()
        testScheduler.runCurrent()
        host.system.lose()
        testScheduler.runCurrent()

        assertTrue(machine.isRunRequested)
        assertFalse(states.contains(RunState.STOPPED))
        assertEquals(0, host.stoppedNotifications)
        requireNotNull(app.held).settle(true)
        assertTrue(restart.await())
        assertEquals(RunState.STARTED, machine.runState.value)
    }

    /** Barrier: the binding is lost, its clean-up not yet run, when the same start comes again. */
    @Test
    fun `a start after a loss its clean-up has not settled yet brings a new run up`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        host.system.lose()
        machine.startAsFlutter().await()
        testScheduler.runCurrent()

        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(2, host.system.binds)
        assertEquals(2, host.startCalls)
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `handleStartAction hands the start to the service channel when attached`() = runTest {
        val host = FakeHost(backgroundScope)
        val tile = wire(host)
        val machine = host.machine

        machine.handleStartAction().await()

        assertEquals(1, tile.outbound.count { it.method == "start" })
        assertEquals(0, host.setupCalls)
    }

    @Test
    fun `handleStartAction is a no-op while a run is already requested`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val startsBefore = host.startCalls

        machine.handleStartAction().await()

        assertEquals(startsBefore, host.startCalls)
        assertEquals(0, host.setupCalls)
    }

    @Test
    fun `handleStartAction reports a missing configuration`() = runTest {
        val host = FakeHost(backgroundScope)
        host.storedSharedState = SharedState()
        val machine = host.machine

        machine.handleStartAction().await()

        assertEquals(listOf(MISSING_CONFIG_MESSAGE), host.toasts)
        assertEquals(0, host.setupCalls)
        assertFalse(machine.isRunRequested)
    }

    @Test
    fun `handleStartAction loads the stored configuration and sets the core up`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        val sent = JsonParser.parseString(File("../../test/fixtures/vpn_routes.json").readText()).asJsonObject
        host.storedSharedState = storedStateFrom("""{"vpnOptions":${sent["all"]}}""").shared

        machine.handleStartAction().await()

        assertEquals("10.1.2.1/24", host.service.lastOptions?.inet4Address)
        assertEquals("fd12::1/64", host.service.lastOptions?.inet6Address)
        assertEquals(1, host.setupCalls)
        assertEquals(1, host.startCalls)
        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(
            ServiceStateMachine.initParams(host.homeDirPath, host.sdkInt),
            host.lastInitParams,
        )
        assertEquals(Gson().toJson(replayOf(StoredState(host.storedSharedState), host.secrets)), host.lastReplay)
    }

    @Test
    fun `a core that rejects the configuration reports its own message`() = runTest {
        val host = FakeHost(backgroundScope)
        host.setupResult = Result.failure(RuntimeException("proxy group not found"))
        val machine = host.machine

        machine.handleStartAction().await()

        assertTrue(host.toasts.contains("proxy group not found"))
        assertEquals(0, host.startCalls)
    }

    @Test
    fun `a core with no saved apply to replay reports a missing configuration`() = runTest {
        for (state in listOf("accepted_absent", "accepted_damaged")) {
            val host = FakeHost(backgroundScope)
            host.setupResult = Result.failure(CoreCallException("conflict", "nothing saved", state = state))

            host.machine.handleStartAction().await()

            assertEquals(listOf(MISSING_CONFIG_MESSAGE), host.toasts.filter { it != host.storedSharedState.startTip })
            assertEquals(0, host.startCalls)
        }
    }

    @Test
    fun `a core setup that throws without a message falls back to the generic one`() = runTest {
        val host = FakeHost(backgroundScope)
        host.setupResult = Result.failure(RuntimeException("   "))
        val machine = host.machine

        machine.handleStartAction().await()

        assertTrue(host.toasts.contains(INVALID_CONFIG_MESSAGE))
        assertEquals(0, host.startCalls)
    }

    @Test
    fun `a service that refuses the start after a good setup is reported`() = runTest {
        val host = FakeHost(backgroundScope)
        host.service.failStart = true
        val machine = host.machine

        machine.handleStartAction().await()

        assertTrue(host.toasts.contains(START_FAILED_MESSAGE))
        assertFalse(machine.isRunRequested)
    }

    @Test
    fun `handleStopAction stops the service itself and reports it to Flutter`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val tile = wire(host)

        machine.handleStopAction().await()

        assertEquals(0, tile.outbound.count { it.method == "start" })
        assertEquals(1, host.stopCalls)
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stoppedNotifications)
    }

    @Test
    fun `a toggle during the native setup cancels the start without reporting a failure`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            host.duringSetup = { machine.handleToggleAction().await() }

            machine.handleStartAction().await()

            assertEquals(1, host.setupCalls)
            assertEquals(0, host.startCalls)
            assertFalse(host.toasts.contains(START_FAILED_MESSAGE))
            assertFalse(machine.isRunRequested)
            assertEquals(RunState.STOPPED, machine.runState.value)
        }

    @Test
    fun `a native start that does not end up running tears the core setup down`() = runTest {
        val cancelled = FakeHost(backgroundScope)
        val cancelledMachine = cancelled.machine
        cancelled.duringSetup = { cancelledMachine.handleToggleAction().await() }
        cancelledMachine.handleStartAction().await()

        val refused = FakeHost(backgroundScope)
        refused.vpnPermissionGranted = false
        refused.machine.handleStartAction().await()

        val rejected = FakeHost(backgroundScope)
        rejected.setupResult = Result.failure(RuntimeException("proxy group not found"))
        rejected.machine.handleStartAction().await()

        for (host in listOf(cancelled, refused, rejected)) {
            assertEquals(1, host.stopCalls)
            assertEquals(0, host.system.listenerStarts)
            assertEquals(0, host.system.binds)
            assertNull(host.runtime)
        }
    }

    @Test
    fun `a native start that runs leaves the core setup alone`() = runTest {
        for (vpn in listOf(true, false)) {
            val host = FakeHost(backgroundScope)
            host.storedSharedState = configuredState(vpn)
            host.machine.handleStartAction().await()

            assertEquals(1, host.system.listenerStarts)
            assertEquals(0, host.stopCalls)
            assertEquals(RunState.STARTED, host.machine.runState.value)
        }
    }

    @Test
    fun `a second start action during the native setup is ignored`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        host.duringSetup = { machine.handleStartAction().await() }

        machine.handleStartAction().await()

        assertEquals(1, host.setupCalls)
        assertEquals(1, host.startCalls)
        assertEquals(RunState.STARTED, machine.runState.value)
    }

    @Test
    fun `handleStopAction is a no-op while nothing is running`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine

        machine.handleStopAction().await()

        assertEquals(0, host.stopCalls)
        assertTrue(host.toasts.isEmpty())
    }

    @Test
    fun `handleStopAction announces itself before stopping`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState().copy(stopTip = "Stopping..."))
        machine.startAsFlutter().await()

        machine.handleStopAction().await()

        assertEquals(listOf("Stopping..."), host.toasts)
        assertEquals(1, host.stopCalls)
    }

    @Test
    fun `handleToggleAction starts when stopped and stops when started`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine

        machine.handleToggleAction().await()
        assertEquals(1, host.startCalls)

        machine.handleToggleAction().await()
        assertEquals(1, host.stopCalls)
    }

    @Test
    fun `a revoke naming an earlier run leaves the current one running`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val revoked = requireNotNull(host.runtime).run
        machine.restartAsFlutter().await()

        machine.deliverRevoke(revoked)

        assertEquals(1, host.stopCalls)
        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `a boot starts without a previous run`() = runTest {
        val host = FakeHost(backgroundScope)

        host.machine.handleBootCompleted().await()

        assertEquals(1, host.startCalls)
        assertEquals(RunState.STARTED, host.machine.runState.value)
    }

    @Test
    fun `a boot starts even after an explicit stop`() = runTest {
        val host = FakeHost(backgroundScope)
        host.machine.handleStartAction().await()
        host.machine.handleStopAction().await()
        assertEquals(RunState.STOPPED, host.machine.runState.value)

        host.machine.handleBootCompleted().await()

        assertEquals(2, host.startCalls)
        assertEquals(RunState.STARTED, host.machine.runState.value)
    }

    @Test
    fun `a boot without saved vpn options stays down`() = runTest {
        val host = FakeHost(backgroundScope)
        host.storedSharedState = SharedState()

        host.machine.handleBootCompleted().await()

        assertEquals(0, host.setupCalls)
        assertEquals(0, host.startCalls)
    }

    @Test
    fun `a boot without the vpn permission starts nothing and shows nothing`() = runTest {
        val host = FakeHost(backgroundScope)
        host.vpnPermissionGranted = false

        host.machine.handleBootCompleted().await()

        assertEquals(0, host.setupCalls)
        assertEquals(0, host.startCalls)
        assertTrue(host.toasts.isEmpty())
    }

    @Test
    fun `a boot starts a proxy-only run without the vpn permission`() = runTest {
        val host = FakeHost(backgroundScope)
        host.vpnPermissionGranted = false
        host.storedSharedState = configuredState(enable = false)

        host.machine.handleBootCompleted().await()

        assertEquals(1, host.startCalls)
    }

    @Test
    fun `a revoke stops the vpn service even with Flutter attached`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        wire(host)

        machine.deliverRevoke(requireNotNull(host.service.revoke()))

        assertEquals(1, host.stopCalls)
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stoppedNotifications)
        assertEquals(0, host.service.tunnelsHeld)
    }

    @Test
    fun `a synced state pushes the notification straight through`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine

        machine.sync(
            SharedState(
                currentProfileName = "Work",
                stopText = "Disconnect",
                onlyStatisticsProxy = true,
            ),
        )

        assertEquals(listOf(NotificationParams("Work", "Disconnect", true)), host.notificationParams)
    }

    @Test
    fun `a start that a stop overtakes never announces STARTED`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        val states = mutableListOf<RunState>()
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
            machine.runState.toList(states)
        }
        host.service.beforeStart = { machine.requestStop() }

        machine.startAsFlutter().await()
        testScheduler.runCurrent()

        assertFalse(states.contains(RunState.STARTED))
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(null, host.runtime)
    }

    @Test
    fun `a start rolled back after the service came up stops it again`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        host.service.beforeStart = {
            host.app = FakeApp(vpnGranted = false)
            machine.startAsFlutter()
        }

        machine.startAsFlutter().await()
        testScheduler.runCurrent()

        assertEquals(1, host.stopCalls)
        assertEquals(null, host.runtime)
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertFalse(machine.isRunRequested)
    }

    @Test
    fun `a start that overtakes another inside the binding window brings up its own run`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            machine.sync(configuredState())
            var second: Deferred<Unit>? = null
            host.service.beforeStart = {
                host.service.beforeStart = null
                second = machine.requestStart(vpnOptions().copy(mtu = 1400))
            }

            machine.requestStart(vpnOptions().copy(mtu = 1500)).await()
            requireNotNull(second).await()
            assertEquals(1400, machine.changes.value!!.actual?.options?.mtu)
            testScheduler.runCurrent()

            assertEquals(2L, host.runtime?.run?.serial)
            with(host.service) { assertEquals(listOf(1, 1, 0), listOf(attached, discarded, detached)) }
            assertEquals(RunState.STARTED, machine.runState.value)
        }

    @Test
    fun `only the newest queued start replaces a stopped service`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val stop = machine.requestStop()
        val older = machine.startAsFlutter()
        val newer = machine.startAsFlutter()

        assertFalse(stop.await())
        older.await()
        newer.await()
        assertEquals(2, host.startCalls)
        assertEquals(RunState.STARTED, machine.runState.value)
    }

    /** Barrier: the first start waits for its binding when the second lands. */
    @Test
    fun `a start that lands while another waits for its binding takes over from it`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        var second: Deferred<Unit>? = null
        host.system.beforeConnect = {
            host.system.beforeConnect = null
            second = machine.requestStart(vpnOptions().copy(mtu = 1400))
        }

        machine.requestStart(vpnOptions().copy(mtu = 1500)).await()
        requireNotNull(second).await()
        assertEquals(1400, machine.changes.value!!.actual?.options?.mtu)
        testScheduler.runCurrent()

        assertEquals(2L, host.runtime?.run?.serial)
        assertEquals(1400, host.service.lastOptions?.mtu)
        with(host.service) { assertEquals(listOf(1, 0, 0), listOf(attached, discarded, detached)) }
        assertEquals(0, host.stoppedNotifications)
    }

    /** Barrier: the proxy run's binding is lost while a VPN start tears it down. */
    @Test
    fun `a binding lost while a start replaces it leaves that start alone`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.requestStart(vpnOptions(enable = false)).await()
        host.service.beforeStop = {
            host.service.beforeStop = null
            host.system.lose()
        }

        machine.requestStart(vpnOptions(enable = true)).await()
        testScheduler.runCurrent()

        assertEquals(2L, host.runtime?.run?.serial)
        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `a start rebinds when the running service is not the one the options ask for`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        host.service.beforeStart = {
            host.service.beforeStart = null
            machine.requestStart(vpnOptions(enable = true))
        }

        machine.requestStart(vpnOptions(enable = false)).await()
        testScheduler.runCurrent()

        assertEquals(2, host.startCalls)
        assertEquals(2, host.system.binds)
        assertEquals(ServiceMode.VPN, host.runtime?.options?.let(ServiceMode::of))
        assertEquals(RunState.STARTED, machine.runState.value)
    }

    @Test
    fun `a stop releases a start that is waiting on the vpn consent`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = FakeApp(holdVpnPreparation = true)
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())

        val start = machine.startAsFlutter()
        testScheduler.runCurrent()
        assertEquals(0, host.startCalls)

        assertTrue(machine.requestStop().await())
        start.await()
        assertEquals(0, host.startCalls)
        assertFalse(requireNotNull(app.held).isLive)
        assertEquals(RunState.STOPPED, machine.runState.value)
    }

    @Test
    fun `a start request that throws is logged and rolled back`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        host.service.beforeStart = { throw IllegalStateException("binder died") }

        machine.startAsFlutter().await()
        assertTrue(host.logs.any { it.contains("binder died") })
        assertFalse(machine.isRunRequested)
        assertEquals(RunState.STOPPED, machine.runState.value)
    }

    @Test
    fun `a restart stops and starts the service under one request`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        assertTrue(machine.restartAsFlutter().await())

        assertEquals(1, host.stopCalls)
        assertEquals(2, host.startCalls)
        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `a stop during a restart keeps the service down`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val states = mutableListOf<RunState>()
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
            machine.runState.drop(1).toList(states)
        }
        host.service.beforeStart = {
            backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
                machine.handleStopAction().await()
            }
        }

        assertFalse(machine.restartAsFlutter().await())
        testScheduler.runCurrent()

        assertFalse(states.contains(RunState.STARTED))
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(null, host.runtime)
        assertFalse(machine.isRunRequested)
        assertEquals(1, host.stoppedNotifications)
    }

    @Test
    fun `a stop between the halves of a restart starts nothing`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        host.service.beforeStop = {
            backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
                machine.handleStopAction().await()
            }
        }

        assertFalse(machine.restartAsFlutter().await())
        testScheduler.runCurrent()

        assertEquals(1, host.startCalls)
        assertEquals(1, host.system.binds)
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stoppedNotifications)
    }

    /** Barrier: the tunnel is open, not yet the Core's, when the system revokes it. */
    @Test
    fun `a revoke before the Core takes the tunnel discards it and never announces STARTED`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            machine.sync(configuredState())
            val states = recordStates(machine)
            host.service.afterTunnelOpened = {
                val revoked = requireNotNull(host.service.revoke())
                eagerly { machine.deliverRevoke(revoked) }
            }

            machine.startAsFlutter().await()
            testScheduler.runCurrent()

            assertFalse(states.contains(RunState.STARTED))
            assertEquals(RunState.STOPPED, machine.runState.value)
            assertNull(host.runtime)
            assertEquals(1, host.service.discarded)
            assertEquals(0, host.service.attached)
            assertEquals(1, host.stoppedNotifications)
            assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
        }

    /** Barrier: the first restart's commit, while a second restart is already the newest. */
    @Test
    fun `a superseded restart never announces STARTED for the newer one`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val states = mutableListOf<RunState>()
        backgroundScope.launch(UnconfinedTestDispatcher(testScheduler)) {
            machine.runState.drop(1).toList(states)
        }
        var second: Deferred<Unit>? = null
        host.system.beforeCommit = {
            host.system.beforeCommit = null
            second = machine.startAsFlutter()
        }

        machine.restartAsFlutter().await()
        requireNotNull(second).await()
        testScheduler.runCurrent()

        assertEquals(listOf(RunState.STARTING, RunState.STARTED), states.distinct())
        assertEquals(RunState.STARTED, states.last())
        assertEquals(1, states.count { it == RunState.STARTED })
        assertEquals(3, host.startCalls)
    }

    /** Barrier: after the start checked its token, before the consent wait registers. */
    @Test
    fun `a stop that lands before the consent wait registers shows no dialog`() = runTest {
        // Eager, so the stop runs to its end inside the barrier as it does on another thread.
        val host = FakeHost(
            CoroutineScope(backgroundScope.coroutineContext + UnconfinedTestDispatcher(testScheduler)),
        )
        val app = FakeApp(holdVpnPreparation = true)
        var dialogs = 0
        app.beforeVpnPrepared = { dialogs++ }
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())
        host.onApp = { call -> if (call == 2) machine.requestStop() }

        machine.startAsFlutter().await()
        testScheduler.runCurrent()
        assertEquals(0, dialogs)

        host.onApp = null
        host.app = FakeApp()
        machine.startAsFlutter().await()
        assertEquals(RunState.STARTED, machine.runState.value)
    }

    @Test
    fun `syncState applies each snapshot before the handler returns`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = ServiceWire()
        host.channel = ServiceChannel(wire, host.machine, backgroundScope) { _, result -> result.notImplemented() }
        val gson = Gson()
        val full = configuredState().copy(
            currentProfileName = "A",
            externalController = "127.0.0.1:1",
        )
        val newer = configuredState(enable = false).copy(
            currentProfileName = "B",
            mitm = true,
            externalController = "127.0.0.1:2",
        )
        host.storedSharedState = configuredState().copy(externalController = "127.0.0.1:3")

        val first = wire.call("syncState", gson.toJson(full))
        assertEquals("A", host.notificationParams.lastOrNull()?.title)
        assertTrue(first.isCompleted)
        assertEquals("", first.await())

        val second = wire.call("syncState", gson.toJson(newer))
        assertEquals("B", host.notificationParams.last().title)
        assertTrue(host.mitm.last())
        assertTrue(second.isCompleted)
        assertEquals("", second.await())

        val invalid = wire.call("syncState", "{")
        assertTrue(invalid.isCompleted)
        assertEquals("Invalid shared state", invalid.await())
        host.channel = null
        host.machine.handleStartAction().await()

        assertEquals(false, host.service.lastOptions?.enable)
        assertTrue(host.lastReplay!!.contains("127.0.0.1:2"))
        assertEquals("B", host.notificationParams.last().title)
        assertEquals(RunState.STARTED, host.machine.runState.value)
    }

    private fun TestScope.usageChannel(host: FakeHost) = ServiceWire().also { wire ->
        host.channel = ServiceChannel(wire, host.machine, backgroundScope) { _, result -> result.notImplemented() }
    }

    @Test
    fun `a batch the service keeps is reported to the app until its engine detaches`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = ServiceWire()
        val engine = CoroutineScope(coroutineContext + Job())
        val channel = ServiceChannel(wire, host.machine, engine) { _, result -> result.notImplemented() }
        Dispatchers.setMain(StandardTestDispatcher(testScheduler))
        try {
            channel.reportUsageKept()
            testScheduler.runCurrent()
            host.spool.accept(true)
            host.source.waiting += 7

            host.spool.collect()
            testScheduler.runCurrent()
            assertEquals(listOf("usageKept"), wire.outbound.map { it.method })

            engine.cancel()
            testScheduler.runCurrent()
            host.source.waiting += 8
            host.spool.collect()
            testScheduler.runCurrent()
            assertEquals(1, wire.outbound.size)
        } finally {
            engine.cancel()
            testScheduler.runCurrent()
            Dispatchers.resetMain()
        }
    }

    @Test
    fun `from off, what moves between the answers to an on and an off is counted`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)

        assertNull(wire.call("setUsageRecording", true).await())
        host.source.traffic(7)
        assertNull(wire.call("setUsageRecording", false).await())

        assertEquals(listOf(7L), host.source.acked)
        assertEquals(1, host.source.stops)
    }

    @Test
    fun `from on, only what moves between the answers to the reopening and the last off is counted`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        assertNull(wire.call("setUsageRecording", true).await())

        assertNull(wire.call("setUsageRecording", false).await())
        host.source.traffic(7)
        assertNull(wire.call("setUsageRecording", true).await())
        host.source.traffic(8)
        assertNull(wire.call("setUsageRecording", false).await())

        assertEquals(listOf(8L), host.source.acked)
        assertEquals(2, host.source.stops)
    }

    @Test
    fun `a switch the spool cannot carry out is answered as a usage failure`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        host.source.onTake = { throw CoreCallException("unavailable", "the core did not answer") }

        val failure = runCatching { wire.call("setUsageRecording", true).await() }.exceptionOrNull()

        assertEquals("USAGE_SPOOL", (failure as FlutterException).code)
    }

    @Test
    fun `a switch waiting behind a step is answered only once it has been carried out`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        val taking = CountDownLatch(1)
        val release = CountDownLatch(1)
        host.source.onTake = {
            host.source.onTake = {}
            taking.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        host.spool.accept(true)
        val step = Thread { host.spool.collect() }.apply { start() }
        assertTrue(taking.await(10, TimeUnit.SECONDS))

        val off = wire.call("setUsageRecording", false)

        assertFalse(off.isCompleted)
        release.countDown()
        assertNull(off.await())
        assertEquals(1, host.source.stops)
        assertFalse(host.source.recording)
        step.join(10_000)
    }

    @Test
    fun `a close a step carries out and fails is answered as a usage failure, though a retry then succeeds`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        val taking = CountDownLatch(1)
        val release = CountDownLatch(1)
        host.source.onTake = {
            host.source.onTake = {}
            taking.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        host.spool.accept(true)
        var stepFailure: Throwable? = null
        val step = Thread { stepFailure = runCatching { host.spool.collect() }.exceptionOrNull() }.apply { start() }
        assertTrue(taking.await(10, TimeUnit.SECONDS))
        host.source.onStop = {
            host.source.onStop = {}
            throw CoreCallException("unavailable", "the core did not answer")
        }

        val off = wire.call("setUsageRecording", false)
        release.countDown()
        step.join(10_000)
        val failure = runCatching { off.await() }.exceptionOrNull()

        assertTrue(stepFailure is CoreCallException)
        assertEquals("USAGE_SPOOL", (failure as FlutterException).code)
        assertEquals(2, host.source.stops)
    }

    @Test
    fun `a close the command carries out itself and fails is answered as a usage failure`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        host.spool.accept(true)
        host.spool.collect()
        host.source.onStop = {
            host.source.onStop = {}
            throw CoreCallException("unavailable", "the core did not answer")
        }

        val failure = runCatching { wire.call("setUsageRecording", false).await() }.exceptionOrNull()

        assertEquals("USAGE_SPOOL", (failure as FlutterException).code)
        assertEquals(1, host.source.stops)
    }

    @Test
    fun `an on after a clear is answered only once a step has opened the recording again`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        assertNull(wire.call("setUsageRecording", true).await())
        assertNull(wire.call("clearUsage", null).await())
        val taking = CountDownLatch(1)
        val release = CountDownLatch(1)
        host.source.onTake = {
            host.source.onTake = {}
            taking.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        val step = Thread { host.spool.collect() }.apply { start() }
        assertTrue(taking.await(10, TimeUnit.SECONDS))

        val on = wire.call("setUsageRecording", true)

        assertFalse(on.isCompleted)
        release.countDown()
        assertNull(on.await())
        step.join(10_000)
        host.source.traffic(7)
        assertNull(wire.call("setUsageRecording", false).await())
        assertEquals(listOf(7L), host.source.acked)
    }

    @Test
    fun `an on sent right after a clear opens the recording again before it is answered`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        assertNull(wire.call("setUsageRecording", true).await())
        assertNull(wire.call("clearUsage", null).await())

        assertNull(wire.call("setUsageRecording", true).await())
        host.source.traffic(7)
        assertNull(wire.call("setUsageRecording", false).await())

        assertEquals(listOf(7L), host.source.acked)
        assertEquals(2, host.source.stops)
    }

    @Test
    fun `a clear whose stop took effect but failed to answer still has the next on record`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        assertNull(wire.call("setUsageRecording", true).await())
        host.source.traffic(5)
        host.spool.collect()
        host.source.onStop = {
            host.source.onStop = {}
            throw CoreCallException("unavailable", "the core did not answer")
        }

        val failure = runCatching { wire.call("clearUsage", null).await() }.exceptionOrNull()
        assertEquals("USAGE_SPOOL", (failure as FlutterException).code)
        assertEquals("5.json", host.spool.head()?.file)

        assertNull(wire.call("setUsageRecording", true).await())
        host.source.traffic(7)
        assertNull(wire.call("setUsageRecording", false).await())

        assertEquals(listOf(5L, 7L), host.source.acked)
    }

    @Test
    fun `a sync is answered at once while the spool is busy`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = usageChannel(host)
        val taking = CountDownLatch(1)
        val release = CountDownLatch(1)
        host.source.onTake = {
            host.source.onTake = {}
            taking.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        host.spool.accept(true)
        var stepFailure: Throwable? = null
        val step = Thread { stepFailure = runCatching { host.spool.collect() }.exceptionOrNull() }.apply { start() }
        assertTrue(taking.await(10, TimeUnit.SECONDS))

        val sync = wire.call("syncState", Gson().toJson(configuredState()))

        assertTrue(sync.isCompleted)
        release.countDown()
        step.join(10_000)
        assertNull(stepFailure)
    }

    @Test
    fun `a sync wins over the stored preferences, but not over the old app's setup they keep`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        host.storedSharedState = configuredState(enable = true).copy(
            currentProfileName = "Stored",
            externalController = "127.0.0.1:3",
        )
        host.storedLegacySetup = legacySetup("Disk")
        machine.sync(
            configuredState(enable = false).copy(currentProfileName = "Synced", externalController = "127.0.0.1:2"),
        )

        machine.handleStartAction().await()
        testScheduler.runCurrent()

        assertEquals(false, host.service.lastOptions?.enable)
        assertEquals("Synced", host.notificationParams.last().title)
        val replay = JsonParser.parseString(host.lastReplay).asJsonObject
        assertEquals("127.0.0.1:2", replay.getAsJsonObject("platform").get("externalController").asString)
        assertEquals(legacySetup("Disk"), replay.getAsJsonObject("legacy"))
    }

    @Test
    fun `a tile started first after an upgrade replays the old app's controller and setup`() = runTest {
        val host = FakeHost(backgroundScope)
        val stored = storedStateFrom(File("../../test/fixtures/shared_state_before_replay.json").readText())
        host.storedSharedState = stored.shared
        host.storedLegacySetup = stored.legacySetup
        host.secrets = PlatformSecrets(secret = "s", hostCredential = "")

        host.machine.handleStartAction().await()

        val replay = JsonParser.parseString(host.lastReplay).asJsonObject
        val platform = replay.getAsJsonObject("platform")
        assertEquals("127.0.0.1:9090", platform.get("externalController").asString)
        assertEquals("s", platform.get("secret").asString)
        assertEquals("HK", replay.getAsJsonObject("legacy").getAsJsonObject("selection").get("Proxy").asString)
        assertEquals(1, host.startCalls)
    }

    @Test
    fun `a start establishes the options synced when its command arrives, not later ones`() =
        runTest {
            val app = FakeApp(holdVpnPreparation = true)
            val host = FakeHost(backgroundScope)
            host.app = app
            val machine = host.machine
            val channel = host.commands
            machine.sync(configuredState().copy(vpnOptions = vpnOptions().copy(mtu = 1500)))
            machine.claimStart(channel, 1)

            val run = machine.finish(channel, 1, deliver = true)
            machine.sync(configuredState().copy(vpnOptions = vpnOptions().copy(mtu = 1400)))
            testScheduler.runCurrent()
            requireNotNull(app.held).settle(true)

            run.await()
            assertEquals(1500, machine.changes.value!!.actual?.options?.mtu)
            assertEquals(1500, host.service.lastOptions?.mtu)
            assertEquals(1500, host.runtime?.options?.mtu)
        }

    @Test
    fun `a start with no options synced gives its claim up`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.claimStart(host.commands, 1)

        machine.finish(host.commands, 1, deliver = true).await()

        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(0, host.startCalls)
    }

    /** Barrier: the system revoked the run, its broadcast not yet delivered, when a start comes. */
    @Test
    fun `a start repeated on a revoked run brings it up again instead of adopting it`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val revoked = requireNotNull(host.service.revoke())

        machine.startAsFlutter().await()
        machine.deliverRevoke(revoked)

        assertEquals(2, host.startCalls)
        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(1, host.service.tunnelsHeld)
        assertEquals(0, host.stoppedNotifications)
    }

    /** Barrier: the receiver matched A and waits while the restart brings B up. */
    @Test
    fun `a revoke of the old run held behind a restart leaves the new run up`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        host.service.beforeStop = {
            host.service.beforeStop = null
            val revoked = requireNotNull(host.service.revoke())
            eagerly { machine.deliverRevoke(revoked) }
        }

        assertTrue(machine.restartAsFlutter().await())
        testScheduler.runCurrent()

        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(0, host.stoppedNotifications)
        assertEquals(2, host.service.attached)
        assertEquals(1, host.service.tunnelsHeld)
    }

    /** Barrier: B is up in the service, not yet committed, when B is revoked. */
    @Test
    fun `a revoke of the new run before its commit fails the restart with one report`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            machine.sync(configuredState())
            machine.startAsFlutter().await()
            val states = recordStates(machine, skipCurrent = true)
            host.system.beforeCommit = {
                host.system.beforeCommit = null
                val revoked = requireNotNull(host.service.revoke())
                eagerly { machine.deliverRevoke(revoked) }
            }

            assertFalse(machine.restartAsFlutter().await())
            testScheduler.runCurrent()

            assertFalse(states.contains(RunState.STARTED))
            assertEquals(RunState.STOPPED, machine.runState.value)
            assertEquals(1, host.stoppedNotifications)
            assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
            assertEquals(0, host.service.tunnelsHeld)
        }

    @Test
    fun `a revoke queued by an earlier process cannot stop this process's run`() = runTest {
        val earlier = FakeHost(backgroundScope)
        earlier.machine.sync(configuredState())
        earlier.machine.startAsFlutter().await()
        val queued = requireNotNull(earlier.service.revoke())
        val current = FakeHost(backgroundScope)

        current.machine.deliverSystemStart()
        current.machine.deliverRevoke(queued)

        assertEquals(queued.serial, current.runtime?.run?.serial)
        assertEquals(RunState.STARTED, current.machine.runState.value)
        assertTrue(current.machine.awaitRunTime() > 0L)
        assertEquals(0, current.stoppedNotifications)
    }

    @Test
    fun `a system start that the service refuses leaves nothing bound or running`() = runTest {
        val host = FakeHost(backgroundScope)
        host.service.failStart = true
        val machine = host.machine

        machine.deliverSystemStart()

        assertTrue(host.toasts.contains(START_FAILED_MESSAGE))
        assertEquals(host.system.binds, host.system.unbinds)
        assertEquals(1, host.stopCalls)
        assertEquals(0, host.service.modulesUp)
        assertEquals(RunState.STOPPED, machine.runState.value)
    }

    /** [tunnel] is what the run did with its descriptor: attached, discarded, detached. */
    private fun stopDuringStart(tunnel: List<Int>, arm: (FakeHost) -> Unit) = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        val states = recordStates(machine)
        arm(host)

        machine.startAsFlutter().await()
        testScheduler.runCurrent()

        assertFalse(states.contains(RunState.STARTED))
        assertFalse(states.contains(RunState.STOPPING))
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertNull(host.runtime)
        assertEquals(0, host.service.tunnelsHeld)
        assertEquals(0, host.service.modulesUp)
        assertEquals(host.system.binds, host.system.unbinds)
        assertEquals(0, host.stoppedNotifications)
        with(host.service) { assertEquals(tunnel, listOf(attached, discarded, detached)) }
        assertEquals(2, host.system.listenerStops)
    }

    /** Barrier: bound and connected, the service not yet started. */
    @Test
    fun `a stop before the service starts keeps it from starting`() {
        lateinit var host: FakeHost
        stopDuringStart(tunnel = listOf(0, 0, 0)) {
            host = it
            it.system.beforeConnect = { it.machine.requestStop() }
        }
        assertEquals(0, host.startCalls)
    }

    /** Barrier: the older start waits for its binding when a stop and then a newer start land. */
    @Test
    fun `a stop before the binding returns keeps the older start off under a newer one`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        var newer: Deferred<Unit>? = null
        host.system.beforeConnect = {
            host.system.beforeConnect = null
            machine.requestStop()
            newer = machine.startAsFlutter()
        }

        machine.startAsFlutter().await()
        requireNotNull(newer).await()
        testScheduler.runCurrent()

        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(2L, host.runtime?.run?.serial)
        with(host.service) { assertEquals(listOf(1, 0, 0), listOf(attached, discarded, detached)) }
        assertEquals(0, host.stoppedNotifications)
    }

    /** Barrier: the tunnel is open, not yet the Core's. */
    @Test
    fun `a stop before the Core takes the tunnel releases it`() =
        stopDuringStart(tunnel = listOf(0, 1, 0)) {
            it.service.afterTunnelOpened = { it.machine.requestStop() }
        }

    /** Barrier: the Core has the tunnel, the run is not yet committed. */
    @Test
    fun `a stop before the commit releases the run the service brought up`() =
        stopDuringStart(tunnel = listOf(1, 0, 1)) {
            it.system.beforeCommit = { it.machine.requestStop() }
        }

    /** Barrier: the service is up, not yet committed, when its binding is lost. */
    @Test
    fun `a binding lost before the commit refuses it`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        val states = recordStates(machine)
        host.system.beforeCommit = { host.system.lose() }

        machine.startAsFlutter().await()
        testScheduler.runCurrent()

        assertFalse(states.contains(RunState.STARTED))
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stoppedNotifications)
        assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
    }

    @Test
    fun `a system start right behind a lost binding brings the service up again`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        host.system.lose()
        assertEquals(RunState.STOPPED, machine.runState.value)
        machine.handleStartAction().await()
        testScheduler.runCurrent()

        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(2, host.startCalls)
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `a binding that reconnects after a loss before the commit still refuses it`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        host.system.beforeCommit = {
            host.system.lose()
            host.system.reconnect()
        }

        machine.startAsFlutter().await()
        testScheduler.runCurrent()

        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stoppedNotifications)
        assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
    }

    @Test
    fun `a lost running service settles to STOPPED and reports one stop`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        host.system.lose()
        testScheduler.runCurrent()

        assertEquals(RunState.STOPPED, machine.runState.value)
        assertEquals(1, host.stoppedNotifications)
        assertEquals(host.system.binds, host.system.unbinds)
        assertEquals(1, host.system.listenerStops)
    }

    @Test
    fun `a replaced binding lost again leaves the new run up`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.requestStart(vpnOptions(enable = false)).await()
        machine.requestStart(vpnOptions(enable = true)).await()

        host.system.lose(binding = 0)
        testScheduler.runCurrent()

        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(1, host.service.tunnelsHeld)
        assertEquals(0, host.stoppedNotifications)
    }

    @Test
    fun `a run the service ended reports no run time before anyone hears of it`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()

        host.service.revoke()

        assertEquals(0L, machine.awaitRunTime())
    }

    /** Barrier: the prepare post is still queued for the main thread when a stop withdraws it. */
    @Test
    fun `a consent request withdrawn before the main thread runs it shows no dialog`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = MainThreadApp()
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())

        val start = machine.startAsFlutter()
        testScheduler.runCurrent()
        machine.requestStop()
        app.runPosted()

        assertEquals(0, app.dialogs)
        start.await()
        host.assertDown()
    }

    /** Barrier: the stop that withdrew the dialog's request has not run yet. */
    @Test
    fun `a start after a withdrawn consent does not wait for the dialog to be answered`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val app = MainThreadApp()
            host.app = app
            val machine = host.machine
            machine.sync(configuredState())
            val first = machine.startAsFlutter()
            testScheduler.runCurrent()
            app.runPosted()
            assertEquals(1, app.dialogs)

            machine.requestStop()
            val second = machine.requestStart(vpnOptions(enable = false))
            testScheduler.runCurrent()

            assertTrue(second.isCompleted)
            second.await()
            first.await()
            assertEquals(RunState.STARTED, machine.runState.value)
        }

    @Test
    fun `a tap during the consent wait closes the dialog and the next tap asks again`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = MainThreadApp()
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())
        val first = machine.startAsFlutter()
        testScheduler.runCurrent()
        app.runPosted()
        assertEquals(1, app.dialogs)

        machine.requestStop()
        testScheduler.runCurrent()
        first.await()

        assertEquals(1, app.dismissed)
        host.assertDown()

        machine.startAsFlutter()
        testScheduler.runCurrent()
        app.runPosted()

        assertEquals(2, app.dialogs)
        assertEquals(1, app.dismissed)
    }

    @Test
    fun `the tile takes taps while a start waits for consent`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = MainThreadApp()
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())
        val start = machine.startAsFlutter()
        testScheduler.runCurrent()
        app.runPosted()

        assertEquals(TileState.INACTIVE, machine.tileState.value)
        assertEquals(RunState.STARTING, machine.runState.value)

        app.consent.onResult(app.requestCode, true)
        start.await()

        assertEquals(TileState.ACTIVE, machine.tileState.value)
    }

    @Test
    fun `the tile is unavailable while the service starts`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = MainThreadApp()
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())
        var duringStart: TileState? = null
        host.service.beforeStart = { duringStart = machine.tileState.value }
        val start = machine.startAsFlutter()
        testScheduler.runCurrent()
        app.runPosted()

        app.consent.onResult(app.requestCode, true)
        start.await()

        assertEquals(TileState.UNAVAILABLE, duringStart)
    }

    @Test
    fun `the tile stays on while a restart of a running service waits for consent`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val app = MainThreadApp()
        host.app = app
        val restart = machine.restartAsFlutter()
        testScheduler.runCurrent()

        app.runPosted()

        assertEquals(TileState.ACTIVE, machine.tileState.value)
        assertEquals(RunState.STARTING, machine.runState.value)

        app.consent.onResult(app.requestCode, true)
        assertTrue(restart.await())
    }

    /** Barrier: the restart is accepted and waits for consent, not yet in a transition, when A is revoked. */
    @Test
    fun `a revoke of the old run while a restart waits for consent keeps the restart`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val app = FakeApp(holdVpnPreparation = true)
        host.app = app
        val restart = machine.restartAsFlutter()
        testScheduler.runCurrent()
        val consent = requireNotNull(app.held)

        machine.deliverRevoke(requireNotNull(host.service.revoke()))

        assertTrue(consent.isLive)
        assertEquals(RunState.STARTING, machine.runState.value)
        assertEquals(0, host.stoppedNotifications)
        assertEquals(1, host.system.listenerStops)
        consent.settle(true)
        assertTrue(restart.await())
        assertEquals(RunState.STARTED, machine.runState.value)
        assertEquals(1, host.service.tunnelsHeld)
    }

    @Test
    fun `a newer start keeps its consent wait when an older stop settles`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = FakeApp(holdVpnPreparation = true)
        host.app = app
        val machine = host.machine
        machine.sync(configuredState())

        val stop = machine.requestStop()
        val start = machine.startAsFlutter()
        testScheduler.runCurrent()

        assertFalse(stop.await())
        val consent = requireNotNull(app.held)
        assertTrue(consent.isLive)
        consent.settle(true)
        start.await()
        assertEquals(RunState.STARTED, machine.runState.value)
    }

    @Test
    fun `a start on a run of the same mode publishes the options the run actually uses`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            machine.sync(configuredState())
            machine.requestStart(vpnOptions().copy(mtu = 1500)).await()
            val started = requireNotNull(machine.changes.value!!.actual)
            machine.requestStart(vpnOptions().copy(mtu = 1400)).await()
            val adopted = machine.changes.value!!.actual

            assertEquals(1500, adopted?.options?.mtu)
            assertEquals(started.startedAt, adopted?.startedAt)
            assertEquals(1, host.startCalls)
        }

    @Test
    fun `a restart publishes the options it brought the run up with`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.requestStart(vpnOptions().copy(mtu = 1500)).await()

        assertTrue(machine.requestRestart(vpnOptions().copy(mtu = 1400)).await())
        val restarted = requireNotNull(machine.changes.value!!.actual)

        assertEquals(1400, restarted.options.mtu)
        assertEquals(restarted.startedAt, machine.awaitRunTime())
        assertEquals(1400, host.runtime?.options?.mtu)
    }

    @Test
    fun `a stopped report queued for start 1 cannot be sent under start 2`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = ServiceWire()
        val channel = ServiceChannel(wire, host.machine, backgroundScope) { _, result -> result.notImplemented() }
        host.channel = channel
        host.stopDelivery = channel::notifyStopped
        val main = QueuedMain()
        Dispatchers.setMain(main)
        try {
            wire.call("syncState", Gson().toJson(SharedState(vpnOptions = vpnOptions()))).await()
            host.vpnPermissionGranted = false
            wire.call("claim", mapOf("revision" to 1)).await()
            wire.call("start", mapOf("revision" to 1)).await()
            assertEquals(1, main.pending)

            host.vpnPermissionGranted = true
            wire.call("claim", mapOf("revision" to 2)).await()
            wire.call("start", mapOf("revision" to 2)).await()
            main.drain()

            val reports = wire.outbound.map { it.method to it.argument<Int>("revision") }
            assertEquals(emptyList<Pair<String, Int?>>(), reports)
            assertEquals(RunState.STARTED, host.machine.runState.value)
            assertEquals(1, host.service.tunnelsHeld)

            host.machine.handleStopAction().await()
            main.drain()
            val stopped = wire.outbound.single()
            assertEquals("stopped", stopped.method)
            assertEquals(2, stopped.argument<Int>("revision"))
        } finally {
            Dispatchers.resetMain()
        }
    }

    @Test
    fun `only the newer failed start reports why the service stopped`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        host.deferStopDelivery = true
        host.vpnPermissionGranted = false
        machine.sync(configuredState())

        machine.requestStart(vpnOptions(), 1).await()
        host.vpnPermissionGranted = true
        host.service.failStart = true
        machine.requestStart(vpnOptions(), 2).await()

        host.drainMainQueue()

        assertEquals(listOf(2), host.deliveredStops)
        assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
        assertEquals(2, machine.changes.value!!.failedOperation)
        assertEquals(RunState.STOPPED, machine.runState.value)
    }

    @Test
    fun `a superseded failure during cleanup leaves reporting to the new start`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            host.vpnPermissionGranted = false
            machine.sync(configuredState())
            var later: Deferred<Unit>? = null
            host.system.beforeStopServices = {
                host.system.beforeStopServices = null
                host.vpnPermissionGranted = true
                host.service.failStart = true
                later = machine.requestStart(vpnOptions(), 2)
            }

            machine.requestStart(vpnOptions(), 1).await()
            requireNotNull(later).await()

            assertEquals(listOf(2), host.deliveredStops)
            assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
            assertEquals(2, machine.changes.value!!.failedOperation)
            assertEquals(RunState.STOPPED, machine.runState.value)
        }

    @Test
    fun `a native stop superseded by a newer start does not report stopped for the newer revision`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            machine.sync(configuredState())
            machine.requestStart(vpnOptions(), 1).await()
            var later: Deferred<Unit>? = null
            host.service.beforeStop = {
                host.service.beforeStop = null
                host.service.failStart = true
                later = machine.requestStart(vpnOptions(), 2)
            }

            machine.handleStopAction().await()
            requireNotNull(later).await()

            assertEquals(listOf(2), host.deliveredStops)
            assertEquals(ServiceFailure.Start.code, machine.changes.value!!.failure)
            assertEquals(2, machine.changes.value!!.failedOperation)
        }

    @Test
    fun `a current TUN fault retires the adopted VPN once with its latest owner and reason`() = runTest {
        val host = FakeHost(backgroundScope)
        host.channel = host.commands
        val machine = host.machine
        machine.sync(configuredState())
        machine.requestStart(vpnOptions(), 1).await()
        val run = requireNotNull(host.runtime).run
        machine.requestStart(vpnOptions(), 5).await()
        machine.handleTunFault(run, "device read failed").await()
        machine.handleTunFault(run, "late").await()
        host.assertDown()
        assertEquals(1, host.startCalls)
        assertEquals(1, host.service.detached)
        assertEquals(0, host.service.modulesUp)
        assertEquals(listOf(5), host.deliveredStops)
        val stopped = requireNotNull(machine.changes.value)
        assertEquals("tun", stopped.failure)
        assertEquals(5, stopped.failedOperation)
        assertEquals("device read failed", stopped.failureMessage)
        assertTrue(stopped.settled)
        assertTrue(host.toasts.isEmpty())
    }

    @Test
    fun `neither an old TUN failure nor a fault during explicit stop fails the next run`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        val old = requireNotNull(host.runtime).run
        assertTrue(machine.restartAsFlutter().await())
        val current = requireNotNull(host.runtime).run
        assertTrue(old != current)
        machine.handleTunFault(old, "stale").await()
        assertEquals(current, host.runtime?.run)
        assertEquals(RunState.STARTED, machine.runState.value)
        host.service.beforeStop = { machine.handleTunFault(current, "stopping") }
        machine.requestStop().await()
        host.assertDown()
        assertNull(machine.changes.value?.failure)
        assertTrue(host.toasts.isEmpty())
    }

    @Test
    fun `a VPN without Flutter consumes an opening fault and stops without restarting`() = runTest {
        val host = FakeHost(backgroundScope)
        var opened = 0
        var closed = 0
        backgroundScope.launch {
            host.machine.observeTunFaults { _, fail ->
                opened++
                fail("poller failed")
                AutoCloseable { closed++ }
            }
        }
        host.machine.deliverSystemStart()
        testScheduler.runCurrent()
        host.assertDown()
        assertEquals(1, opened)
        assertEquals(1, closed)
        assertEquals(1, host.startCalls)
        assertEquals(0, host.service.modulesUp)
        assertEquals(1, host.toasts.count { it == "poller failed" })
    }

    @Test
    fun `a newly attached Flutter without a claim cannot swallow a native VPN fault`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.deliverSystemStart()
        val run = requireNotNull(host.runtime).run
        machine.changeAttachment { host.channel = host.commands }
        machine.handleTunFault(run, "read failed").await()
        host.assertDown()
        assertEquals(1, host.toasts.count { it == "read failed" })
        assertNull(machine.changes.value?.failedOperation)
    }

    @Test
    fun `a lost watch resubscribes for the VPN only and closes when that run ends`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        var opened = 0
        var closed = 0
        lateinit var fail: (String) -> Unit
        backgroundScope.launch {
            machine.observeTunFaults { lost, report ->
                opened++
                if (opened == 1) lost() else fail = report
                AutoCloseable { closed++ }
            }
        }
        machine.sync(configuredState())
        machine.startAsFlutter().await()
        testScheduler.runCurrent()
        assertEquals(1, closed)
        assertEquals(RunState.STARTED, machine.runState.value)
        testScheduler.advanceTimeBy(1_001)
        testScheduler.runCurrent()
        assertEquals(2, opened)
        machine.requestStop().await()
        testScheduler.runCurrent()
        assertEquals(2, closed)
        machine.requestStart(vpnOptions(false), 2).await()
        fail("late")
        testScheduler.runCurrent()
        assertEquals(2, opened)
        assertEquals(RunState.STARTED, machine.runState.value)
        assertNull(machine.changes.value?.failure)
    }

    @Test
    fun `an adopted run reports its latest Flutter command revision on revoke`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.sync(configuredState())
        machine.requestStart(vpnOptions(), 1).await()
        machine.requestStart(vpnOptions(), 5).await()

        val revoked = requireNotNull(host.service.revoke())
        machine.handleBroadcast(BroadcastAction.VPN_REVOKED, revoked.extras()::get).await()

        assertEquals(listOf(5), host.deliveredStops)
    }

    @Test
    fun `a service loss racing ahead of a stop still publishes STOPPED without reporting the old run`() =
        runTest {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            machine.sync(configuredState())
            machine.requestStart(vpnOptions(), 1).await()

            val stop = machine.requestStop()
            assertEquals(RunState.STOPPING, machine.runState.value)
            host.system.lose()

            assertTrue(stop.await())
            testScheduler.runCurrent()

            assertEquals(RunState.STOPPED, machine.runState.value)
            assertEquals(emptyList<Int>(), host.deliveredStops)
        }
    private fun TestScope.wire(host: FakeHost, scope: CoroutineScope = backgroundScope) = ServiceWire().also { wire ->
        val channel = ServiceChannel(wire, host.machine, scope) { _, _ -> }
        host.channel = channel
        machines[wire] = host.machine
    }

    private val machines = WeakHashMap<ServiceWire, ServiceStateMachine>()

    private fun ServiceWire.command(
        action: String,
        revision: Int,
        expected: Int? = null,
        options: VpnOptions? = null,
        autoRun: Boolean = false,
    ): Deferred<Any?> {
        options?.let {
            val state = machines[this]?.let(synced::get) ?: SharedState()
            call("syncState", Gson().toJson(state.copy(vpnOptions = it)))
        }
        return call(action, mapOf("revision" to revision, "expected" to expected, "autoRun" to autoRun))
    }

    private fun FakeHost.assertDown() {
        assertEquals(RunState.STOPPED, machine.runState.value)
        assertNull(runtime)
        assertEquals(0, service.tunnelsHeld)
        assertFalse(machine.isRunRequested)
    }

    @Test
    fun `one subscription follows the actual run and rechecks holds on replay`() = runTest {
        Dispatchers.setMain(StandardTestDispatcher(testScheduler))
        try {
            val host = FakeHost(backgroundScope)
            val wire = wire(host)
            wire.listen(1)
            testScheduler.runCurrent()
            val idle = wire.snapshot()
            assertFalse(idle.has("state"))
            assertTrue(idle["settled"].asBoolean)
            assertFalse(idle["wanted"].asBoolean)
            assertFalse(idle["paused"].asBoolean)
            wire.command("claim", 1).await()
            testScheduler.runCurrent()
            assertTrue(wire.snapshot()["wanted"].asBoolean)
            assertFalse(wire.snapshot().has("actual"))
            val options = vpnOptions().copy(mtu = 1400)
            wire.command("start", 1, options = options).await()
            testScheduler.runCurrent()
            val started = wire.snapshot()
            assertEquals(RunState.STARTED, host.machine.runState.value)
            assertFalse(started.has("state"))
            assertTrue(started["settled"].asBoolean)
            assertEquals(1, started["owner"].asInt)
            assertTrue(started["intent"].asLong > idle["intent"].asLong)
            val runtime = requireNotNull(host.runtime)
            assertEquals(runtime.run, Gson().fromJson(started["run"], RunId::class.java))
            val actual = started["actual"].asJsonObject
            assertEquals(runtime.startedAtMillis, actual["startedAt"].asLong)
            assertEquals(options, Gson().fromJson(actual["options"], VpnOptions::class.java))
            wire.command("claim", 2).await()
            testScheduler.runCurrent()
            val preparing = wire.snapshot()
            assertEquals(RunState.STARTING, host.machine.runState.value)
            assertFalse(preparing["settled"].asBoolean)
            assertEquals(2, preparing["owner"].asInt)
            assertEquals(started["run"], preparing["run"])
            assertEquals(actual, preparing["actual"])
            assertEquals(2, wire.observations.last()["seen"])
            wire.command("start", 2).await()
            testScheduler.runCurrent()
            assertEquals(RunState.STARTED, host.machine.runState.value)
            assertTrue(wire.snapshot()["settled"].asBoolean)
            assertEquals(started["run"], wire.snapshot()["run"])
            host.service.revoke()
            wire.listen(2)
            testScheduler.runCurrent()
            assertFalse(wire.snapshot().has("run"))
            assertFalse(wire.snapshot().has("actual"))
            assertEquals(2, wire.observations.last()["listener"])
            assertTrue(wire.snapshot()["seq"].asLong > started["seq"].asLong)
            host.channel!!.detach()
            testScheduler.runCurrent()
        } finally {
            Dispatchers.resetMain()
        }
    }

    @Test
    fun `cleanup cannot attribute a superseded failure to a new claim`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = wire(host)
        host.vpnPermissionGranted = false
        wire.command("claim", 1).await()
        host.system.beforeStopListener = {
            host.system.beforeStopListener = null
            wire.command("claim", 2)
        }
        wire.command("start", 1, options = vpnOptions()).await()
        val next = requireNotNull(host.machine.changes.value)
        assertEquals(2, next.owner)
        assertNull(next.failure)
        wire.command("start", 2).await()
        val failed = requireNotNull(host.machine.changes.value)
        assertEquals("vpn_permission", failed.failure)
        assertEquals(2, failed.failedOperation)
    }

    @Test
    fun `direct stop withdraws an accepted take or policy even before the reply is read`() = runTest {
        for (pending in listOf("take", "pause", "resume")) for (entry in listOf("stop", "system", "toggle")) {
            if (pending == "pause" && entry == "toggle") continue
            val host = FakeHost(backgroundScope)
            val wire = wire(host)
            if (pending == "take") {
                host.machine.handleStartAction().await()
            } else {
                wire.command("claim", 1).await()
                wire.command("start", 1, options = vpnOptions()).await()
                if (pending == "resume") wire.command("pause", 2, 1).await()
            }
            val reply = wire.command(pending, 3, if (pending == "resume") 2 else 1)
            val stop = when (entry) {
                "system" -> host.machine.handleStopAction()
                "toggle" -> host.machine.handleToggleAction()
                else -> wire.command("stop", 4)
            }
            assertFalse(host.machine.isRunRequested)
            assertFalse(host.machine.changes.value!!.wanted)
            wire.command("start", 3, options = vpnOptions()).await()
            assertNull(wire.command("resume", 5, 3).await())
            assertEquals(if (entry == "stop") 0L else Unit, stop.await())
            reply.await()
            host.assertDown()
            assertEquals(if (pending == "take") 0 else 1, host.system.listenerStarts)
        }
    }

    @Test
    fun `bound release closes the listener before announcing idle`() = runTest {
        for (lost in listOf(true, false)) {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            machine.requestStart(vpnOptions()).await()
            val samples = mutableListOf<Boolean>()
            host.system.beforeStopListener = {
                machine.requestStop()
                machine.refresh()
                samples += machine.changes.value!!.settled
            }
            if (lost) host.system.lose()
            else machine.handleBroadcast(BroadcastAction.VPN_REVOKED, requireNotNull(host.service.revoke()).extras()::get)
            assertFalse(machine.changes.value!!.settled)
            machine.requestStop().await()
            testScheduler.runCurrent()
            assertEquals(listOf(false), samples)
            assertTrue(machine.changes.value!!.settled)
            assertEquals(1, host.system.unbinds)
        }
    }

    @Test
    fun `engine replacement prevents unsent reports but cannot undo an earlier delivery`() = runTest {
        val main = QueuedMain()
        Dispatchers.setMain(main)
        try {
            for (delivered in listOf(false, true)) {
                val host = FakeHost(backgroundScope)
                val first = wire(host)
                host.stopDelivery = host.channel!!::notifyStopped
                first.command("claim", 1).await()
                first.command("start", 1, options = vpnOptions()).await()
                host.machine.handleStopAction().await()
                if (delivered) main.drain()
                val second = ServiceWire()
                val next = ServiceChannel(second, host.machine, backgroundScope) { _, _ -> }
                host.machine.changeAttachment { host.channel = next }!!.detach()
                host.stopDelivery = next::notifyStopped
                second.command("claim", 1).await()
                second.command("start", 1).await()
                main.drain()
                assertEquals(if (delivered) 1 else 0, first.outbound.size)
                assertTrue(second.outbound.isEmpty())
                host.machine.handleStopAction().await()
                main.drain()
                assertEquals(1, second.outbound.single().argument<Int>("revision"))
            }
        } finally {
            Dispatchers.resetMain()
        }
    }

    @Test
    fun `a superseded setup retires even when the successor has only an offer or claim`() = runTest {
        for (taken in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            val gate = CompletableDeferred<Unit>()
            host.duringSetup = { gate.await() }
            val first = machine.handleStartAction()
            testScheduler.runCurrent()
            assertEquals(1, host.setupCalls)
            machine.handleStopAction().await()
            assertFalse(machine.changes.value!!.settled)
            val wire = wire(host)
            machine.handleStartAction().await()
            if (taken) assertEquals(0L, wire.command("take", 1).await())
            gate.complete(Unit)
            first.await()
            assertTrue(machine.isRunRequested)
            assertEquals("the unsubmitted successor cannot take on cleanup", 1, host.stopCalls)
            machine.handleStopAction().await()
            assertTrue(machine.changes.value!!.settled)
            assertEquals(0, host.system.binds)
            assertEquals(0, host.system.listenerStarts)
        }
    }

    @Test
    fun `always on stopped before delivery closes the unbound service before idle`() = runTest {
        for (system in listOf(true, false)) for (taken in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            val wire = wire(host)
            machine.deliverSystemStart()
            if (taken) assertEquals(0L, wire.command("take", 1).await())
            val samples = mutableListOf<Boolean>()
            host.system.beforeStopServices = { samples += machine.changes.value!!.settled }
            host.system.beforeStopListener = { samples += machine.changes.value!!.settled }
            val stop = if (system) machine.handleStopAction() else machine.requestStop()
            val before = machine.changes.value!!.settled
            stop.await()
            wire.answer(false)
            testScheduler.runCurrent()
            assertEquals(1, host.stopCalls)
            assertEquals(listOf(false, false), samples)
            assertFalse(before)
            assertEquals(1, host.system.listenerStops)
            assertTrue(machine.changes.value!!.settled)
            assertEquals(0, host.system.binds)
        }
    }

    @Test
    fun `a submitted successor takes over cleanup until it exits`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        val a = CompletableDeferred<Unit>()
        val b = CompletableDeferred<Unit>()
        host.duringSetup = { a.await() }
        val first = machine.handleStartAction()
        testScheduler.runCurrent()
        machine.handleStopAction().await()
        host.duringSetup = { b.await() }
        val second = machine.handleStartAction()
        testScheduler.runCurrent()
        a.complete(Unit)
        first.await()
        assertEquals(0, host.stopCalls)
        machine.requestStop().await()
        assertFalse(machine.changes.value!!.settled)
        b.complete(Unit)
        second.await()
        assertEquals(1, host.stopCalls)
        assertTrue(machine.changes.value!!.settled)
    }

    @Test
    fun `two unbound jobs must both finish before a repeated stop settles`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        val a = CompletableDeferred<Unit>()
        val b = CompletableDeferred<Unit>()
        host.duringSetup = { a.await() }
        val first = machine.handleStartAction()
        testScheduler.runCurrent()
        machine.handleStopAction().await()
        host.duringSetup = { b.await() }
        val second = machine.handleStartAction()
        testScheduler.runCurrent()
        machine.requestStop().await()
        b.complete(Unit)
        second.await()
        machine.refresh()
        assertFalse(machine.changes.value!!.settled)
        a.complete(Unit)
        first.await()
        assertTrue(machine.changes.value!!.settled)
        assertEquals(0, host.system.listenerStarts)
    }

    @Test
    fun `old queued handlers lose admission on engine replacement`() = runTest {
        val host = FakeHost(backgroundScope)
        val first = wire(host)
        val prior = requireNotNull(first.handler)
        val next = ServiceWire()
        val replacement = ServiceChannel(next, host.machine, backgroundScope) { _, _ -> }
        val old = host.machine.changeAttachment { host.channel = replacement }!!
        old.detach()
        first.handler = prior
        next.command("claim", 1).await()
        next.call("syncState", Gson().toJson(configuredState(false))).await()
        for (method in listOf("stop", "claim", "take", "rollback", "restore", "pause", "resume",
            "start", "cancel", "restart", "syncState")) {
            val args = if (method == "syncState") Gson().toJson(configuredState()) else mapOf("revision" to 2)
            val error = runCatching { first.call(method, args).await() }.exceptionOrNull()
            assertEquals(method, "DETACHED", (error as? FlutterException)?.code)
        }
        old.detach()
        next.command("start", 1).await()
        assertFalse(host.runtime!!.options.enable)
        assertEquals(1, host.system.listenerStarts)
    }

    @Test
    fun `restart keeps the confirmed controller even when the result is lost`() = runTest {
        for (method in listOf("pause", "rollback")) for (accepted in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            val wire = wire(host)
            wire.command("claim", 1).await()
            wire.command("start", 1, options = vpnOptions()).await()
            val old = host.runtime!!.run
            val args = mapOf<String, Any>("expected" to 1, "revision" to 2,
                "generation" to old.generation, "serial" to if (accepted) old.serial else 0L)
            wire.call("restart", args)
            testScheduler.runCurrent()
            assertEquals(accepted, old != host.runtime!!.run)
            assertNull(wire.call("restart", args + ("revision" to 3)).await())
            assertEquals(if (accepted) 2 else 1, host.machine.revision(host.channel!!))
            assertEquals(0L, wire.command(method, 4, 1).await())
            testScheduler.runCurrent()
            host.assertDown()
            assertEquals(host.system.listenerStarts, host.system.listenerStops)
            assertNull(wire.call("restart", args).await())
            host.assertDown()
        }
    }

    @Test
    fun `unbound cleanup stays unsettled through cancellation failure and detach`() = runTest {
        for (entry in listOf("cancel", "permission", "setup", "detach", "finish")) {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            val samples = mutableListOf<Boolean>()
            fun sample() { samples += requireNotNull(machine.changes.value).settled }
            host.system.beforeStopServices = {
                machine.refresh()
                sample()
            }
            host.system.beforeStopListener = { sample() }
            when (entry) {
                "detach", "finish" -> {
                    val wire = wire(host)
                    wire.command("claim", 1).await()
                    if (entry == "detach") {
                        host.channel!!.detach()
                        sample()
                    } else wire.command("cancel", 1).await()
                }
                else -> {
                    if (entry == "cancel") host.duringSetup = {
                        machine.handleToggleAction().await()
                        machine.requestStop().await()
                        sample()
                    }
                    if (entry == "permission") host.vpnPermissionGranted = false
                    if (entry == "setup") host.setupResult = Result.failure(RuntimeException("invalid"))
                    machine.handleStartAction().await()
                }
            }
            testScheduler.runCurrent()
            assertTrue(entry, samples.isNotEmpty() && samples.none { it })
            assertTrue(entry, machine.changes.value!!.settled)
            assertEquals(entry, 0, host.system.binds)
            assertEquals(entry, 1, host.stopCalls)
        }
    }

    @Test
    fun `a lost binding blocks idle even before the release job starts`() = runTest {
        val host = FakeHost(backgroundScope)
        host.machine.requestStart(vpnOptions()).await()
        host.system.lose()
        val stop = host.machine.requestStop()
        assertFalse(host.machine.changes.value!!.settled)
        stop.await()
        testScheduler.runCurrent()
        assertTrue(host.machine.changes.value!!.settled)
        assertEquals(1, host.system.listenerStops)
    }

    @Test
    fun `claim is stoppable before options and an old finish cannot use a later claim`() = runTest {
        val main = QueuedMain()
        Dispatchers.setMain(main)
        try {
            for (running in listOf(false, true)) {
                val host = FakeHost(backgroundScope)
                val wire = wire(host)
                host.stopDelivery = host.channel!!::notifyStopped
                if (running) host.machine.startAsFlutter().await()
                assertEquals(0L, wire.command("claim", 1).await())
                assertEquals(RunState.STARTING, host.machine.runState.value)
                host.machine.handleStopAction().await()
                wire.command("start", 1, options = vpnOptions()).await()
                host.assertDown()
                assertEquals(if (running) 1 else 0, host.system.binds)
                assertEquals(host.system.binds, host.system.listenerStarts)
                wire.command("claim", 2).await()
                wire.command("stop", 3).await()
                wire.command("claim", 4).await()
                wire.command("start", 2, options = vpnOptions()).await()
                assertNull(wire.command("restart", 4, options = vpnOptions()).await())
                wire.command("start", 4, options = vpnOptions(false).copy(mtu = 1400)).await()
                assertEquals(vpnOptions(false).copy(mtu = 1400), host.runtime?.options)
                assertEquals(if (running) 2 else 1, host.system.listenerStarts)
                main.drain()
                assertTrue(wire.outbound.isEmpty())
            }
        } finally {
            Dispatchers.resetMain()
        }
    }

    @Test
    fun `a revoke or loss in preparation belongs only to the old run`() = runTest {
        for (lost in listOf(false, true)) for (method in listOf("start", "restore")) {
            val host = FakeHost(backgroundScope)
            val wire = usageChannel(host)
            host.machine.startAsFlutter().await()
            val old = requireNotNull(host.runtime)
            if (method == "restore") assertEquals(old.startedAtMillis, wire.command("restore", 1).await())
            wire.command("claim", 2).await()
            if (lost) host.system.lose() else host.machine.deliverRevoke(requireNotNull(host.service.revoke()))
            testScheduler.runCurrent()
            assertNull(host.runtime)
            assertEquals(0, host.stoppedNotifications)
            wire.command("start", 2, options = vpnOptions()).await()
            assertTrue(host.runtime?.run != old.run)
            assertEquals(2, host.system.listenerStarts)
            assertEquals(1, host.service.tunnelsHeld)
        }
    }

    @Test
    fun `read failure adopts only a live run and transfers reports`() = runTest {
        Dispatchers.setMain(StandardTestDispatcher(testScheduler))
        try {
            val host = FakeHost(backgroundScope)
            val wire = wire(host)
            host.stopDelivery = host.channel!!::notifyStopped
            host.machine.startAsFlutter().await()
            val old = requireNotNull(host.runtime)
            wire.command("claim", 2).await()
            wire.command("cancel", 2).await()
            assertEquals(old.run, host.runtime?.run)
            assertEquals(old.observation, host.runtime?.observation)
            assertEquals(1, host.system.listenerStarts)
            assertEquals(0, host.stopCalls)
            host.machine.deliverRevoke(requireNotNull(host.service.revoke()))
            testScheduler.runCurrent()
            assertEquals(2, wire.outbound.single().argument<Int>("revision"))
        } finally {
            Dispatchers.resetMain()
        }
    }

    @Test
    fun `stop and rollback receipts follow listener and tunnel cleanup`() = runTest {
        for (action in listOf("stop", "rollback")) {
            val jobs = QueuedMain()
            val host = FakeHost(CoroutineScope(backgroundScope.coroutineContext + jobs))
            val wire = wire(host)
            wire.command("claim", 1).await()
            val started = wire.command("start", 1, options = vpnOptions())
            jobs.drain()
            started.await()
            val stopped = wire.command(action, 2, 1)
            testScheduler.runCurrent()
            assertFalse(host.machine.isRunRequested)
            assertEquals(1, host.service.tunnelsHeld)
            assertFalse(stopped.isCompleted)
            jobs.drain()
            assertEquals(0L, stopped.await())
            assertEquals(1, host.system.listenerStops)
            host.assertDown()
        }
    }

    @Test
    fun `stop retires immediately before a newer preparation can fall back`() = runTest {
        for (fails in listOf(true, false)) {
            val jobs = QueuedMain()
            val host = FakeHost(CoroutineScope(backgroundScope.coroutineContext + jobs))
            val wire = usageChannel(host)
            val initial = host.machine.startAsFlutter()
            jobs.drain()
            initial.await()
            val old = requireNotNull(host.runtime)
            val stopped = wire.command("stop", 1)
            wire.command("claim", 2).await()
            val reply = if (fails) wire.command("cancel", 2) else wire.command("start", 2, options = vpnOptions())
            assertEquals(2, jobs.pending)
            jobs.runNewest()
            testScheduler.runCurrent()
            reply.await()
            if (fails) {
                host.assertDown()
            } else {
                assertTrue(old.run != host.runtime?.run)
                assertEquals(2, host.startCalls)
            }
            jobs.drain()
            assertNull(stopped.await())
            if (fails) host.assertDown() else assertEquals(1, host.service.tunnelsHeld)
        }
    }

    @Test
    fun `restore claims with the snapshot before dispatch`() = runTest {
        for (running in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            val wire = usageChannel(host)
            assertNull(wire.command("restore", 1).await())
            assertFalse(host.machine.isRunRequested)
            if (running) host.machine.startAsFlutter().await()
            val snapshot = wire.command("restore", 2, autoRun = true)
            host.machine.handleStopAction().await()
            assertEquals(running, (snapshot.await() as Long) > 0L)
            testScheduler.runCurrent()
            wire.command("start", 2, options = vpnOptions()).await()
            host.assertDown()
            assertEquals(if (running) 1 else 0, host.system.listenerStarts)
        }
    }

    private val submittedEntries = listOf("start", "toggle", "vpn", "boot", "consent")

    private suspend fun TestScope.holdSubmittedStart(host: FakeHost, entry: String): (Boolean) -> Unit {
        val setup = CompletableDeferred<Unit>()
        host.duringSetup = { setup.await() }
        val app = FakeApp(holdVpnPreparation = true)
        when (entry) {
            "start" -> host.machine.handleStartAction()
            "toggle" -> host.machine.handleToggleAction()
            "vpn" -> host.machine.handleBroadcast(BroadcastAction.VPN_START_REQUESTED) { null }
            "boot" -> host.machine.handleBootCompleted()
            else -> {
                host.app = app
                val first = wire(host)
                first.command("claim", 1).await()
                first.command("start", 1, options = vpnOptions())
            }
        }
        testScheduler.runCurrent()
        if (entry == "consent") host.channel!!.detach() else assertEquals(1, host.setupCalls)
        assertEquals(0, host.system.binds)
        return { allowed ->
            if (entry == "consent") requireNotNull(app.held).settle(allowed) else setup.complete(Unit)
        }
    }

    @Test
    fun `a stop or failure can reach the restoring engine before its idle snapshot`() = runTest {
        Dispatchers.setMain(StandardTestDispatcher(testScheduler))
        try {
            for (entry in submittedEntries) for (stop in listOf(true, false)) {
                val host = FakeHost(backgroundScope)
                val finish = holdSubmittedStart(host, entry)
                val replies = QueuedMain()
                val second = wire(host, CoroutineScope(backgroundScope.coroutineContext + replies))
                host.stopDelivery = host.channel!!::notifyStopped
                val snapshot = second.command("restore", 7, autoRun = false)
                testScheduler.runCurrent()
                if (stop) host.machine.handleStopAction().await() else host.service.failStart = true
                finish(false)
                testScheduler.runCurrent()
                val report = second.outbound.single()
                assertEquals("stopped", report.method)
                assertEquals(7, report.argument<Int>("revision"))
                val failure = when {
                    stop -> null
                    entry == "consent" -> "vpn_permission"
                    else -> "service"
                }
                assertFalse(report.hasArgument("failure"))
                assertEquals(failure, host.machine.changes.value!!.failure)
                assertFalse(snapshot.isCompleted)
                replies.drain()
                assertNull(snapshot.await())
                host.assertDown()
                assertEquals(0, host.system.listenerStarts)
            }
        } finally {
            Dispatchers.resetMain()
        }
    }

    @Test
    fun `restore during setup or consent observes the submitted run and can pause it`() = runTest {
        for (entry in submittedEntries) for (auto in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            val finish = holdSubmittedStart(host, entry)
            val second = wire(host)
            val snapshot = second.command("restore", 1, autoRun = auto)
            testScheduler.runCurrent()
            finish(true)
            testScheduler.runCurrent()
            assertEquals(entry, 1, host.startCalls)
            val committed = requireNotNull(host.runtime)
            assertEquals(entry, committed.startedAtMillis, snapshot.await())
            assertEquals(1, host.service.tunnelsHeld)
            assertEquals(1, host.system.listenerStarts)
            assertEquals(0L, second.command("pause", 2, 1).await())
            testScheduler.runCurrent()
            host.assertDown()
            assertEquals(1, host.system.listenerStops)
        }
    }

    @Test
    fun `failure to load preferences logs the exception and abandons the start`() = runTest {
        val host = FakeHost(backgroundScope)
        val failure = IllegalStateException("invalid preferences")
        host.loadFailure = failure
        host.machine.handleStartAction().await()
        host.assertDown()
        assertEquals(listOf("Unable to restore service state: $failure"), host.logs)
    }

    @Test
    fun `restore during establishment takes only that committed run and can pause it`() = runTest {
        for (vpn in listOf(false, true)) for (attached in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            host.storedSharedState = configuredState(vpn)
            val connect = CompletableDeferred<Unit>()
            host.system.beforeConnect = { connect.await() }
            if (attached) {
                val first = wire(host)
                first.command("claim", 1).await()
                first.command("start", 1, options = vpnOptions(vpn))
            } else host.machine.handleStartAction()
            testScheduler.runCurrent()
            assertEquals(1, host.system.binds)
            assertNull(host.runtime)
            host.channel?.detach()
            val second = wire(host)
            val snapshot = second.command("restore", 1)
            testScheduler.runCurrent()
            connect.complete(Unit)
            testScheduler.runCurrent()
            val committed = requireNotNull(host.runtime)
            assertEquals(committed.startedAtMillis, snapshot.await())
            second.command("start", 1, options = vpnOptions(vpn)).await()
            assertEquals(committed.run, host.runtime?.run)
            assertEquals(1, host.system.listenerStarts)
            assertEquals(0L, second.command("pause", 2, 1).await())
            testScheduler.runCurrent()
            host.assertDown()
            assertEquals(1, host.system.listenerStops)
        }
    }

    @Test
    fun `restore observing a transition cannot retry autoRun or steal another channel's run`() = runTest {
        for (setup in listOf(true, false)) {
            for (event in listOf("stop", "failure", "replace", "detach", "reattach")) {
                val host = FakeHost(backgroundScope)
                val gate = CompletableDeferred<Unit>()
                if (setup) host.duringSetup = { gate.await() } else host.system.beforeConnect = { gate.await() }
                host.machine.handleStartAction()
                testScheduler.runCurrent()
                assertEquals(if (setup) 0 else 1, host.system.binds)
                val first = wire(host)
                val old = first.command("restore", 1, autoRun = true)
                val next = when (event) {
                    "reattach" -> wire(host)
                    "replace" -> first
                    else -> null
                }
                if (event == "failure") {
                    if (setup) host.setupResult = Result.failure(IllegalStateException())
                    else host.service.failStart = true
                }
                if (event == "detach") host.channel!!.detach()
                val newer = when (event) {
                    "stop" -> host.machine.handleStopAction()
                    "replace" -> {
                        first.command("claim", 2).await()
                        first.command("start", 2, options = vpnOptions(false))
                    }
                    "reattach" -> next!!.command("restore", 1, autoRun = true)
                    else -> null
                }
                testScheduler.runCurrent()
                gate.complete(Unit)
                testScheduler.runCurrent()
                assertNull(old.await())
                when (event) {
                    "detach" -> assertEquals(RunState.STARTED, host.machine.runState.value)
                    "replace", "reattach" -> {
                        val receipt = newer!!.await()
                        if (event == "reattach") assertNotNull(receipt)
                        else assertEquals(vpnOptions(false), host.runtime?.options)
                        val revision = if (event == "replace") 2 else 1
                        assertEquals(0L, next!!.command("pause", 3, revision).await())
                        testScheduler.runCurrent()
                        host.assertDown()
                    }
                    else -> host.assertDown()
                }
            }
        }
    }

    @Test
    fun `pause and resume retain only conditional rights until stop or rollback`() = runTest {
        for (end in listOf("stop", "rollback")) for (phase in 0..2) {
            val host = FakeHost(backgroundScope)
            val wire = usageChannel(host)
            wire.command("claim", 1).await()
            assertEquals(0L, wire.command("pause", 2, 1).await())
            wire.command("start", 1, options = vpnOptions()).await()
            if (phase > 0) assertEquals(0L, wire.command("resume", 3, 2).await())
            if (phase == 2) wire.command("start", 3, options = vpnOptions()).await()
            val last = if (phase > 0) 3 else 2
            if (end == "stop") host.machine.handleStopAction().await()
            else assertEquals(0L, wire.command("rollback", 4, last).await())
            assertNull(wire.command("resume", 5, last).await())
            wire.command("start", 3, options = vpnOptions()).await()
            testScheduler.runCurrent()
            host.assertDown()
            assertEquals(if (phase == 2) 1 else 0, host.system.listenerStarts)
        }
    }

    @Test
    fun `every system entry claims before dispatch and a late wake takes only the latest offer`() = runTest {
        for (entry in 0..3) {
            val host = FakeHost(backgroundScope)
            val wire = wire(host)
            val machine = host.machine
            fun submit() = when (entry) {
                0 -> machine.handleStartAction()
                1 -> machine.handleToggleAction()
                2 -> machine.handleBroadcast(BroadcastAction.VPN_START_REQUESTED) { null }
                else -> machine.handleBootCompleted()
            }
            submit()
            assertEquals(RunState.STARTING, machine.runState.value)
            machine.handleStopAction()
            assertFalse(machine.isRunRequested)
            assertNull(wire.command("take", 1).await())
            submit()
            assertEquals(0L, wire.command("take", 2).await())
            assertNull(wire.command("take", 3).await())
            wire.answer(false)
            wire.answer(true, 1)
            wire.command("start", 2, options = vpnOptions()).await()
            assertEquals(1, host.system.listenerStarts)
            machine.handleStopAction()
            submit()
            assertEquals(0L, wire.command("take", 4).await())
            machine.handleStopAction()
            wire.command("start", 4, options = vpnOptions()).await()
            testScheduler.runCurrent()
            host.assertDown()
            assertEquals(1, host.system.listenerStarts)
        }
    }

    @Test
    fun `a submitted native start can be stopped before setup runs`() = runTest {
        val host = FakeHost(backgroundScope)
        val machine = host.machine
        machine.handleStartAction()
        assertEquals(RunState.STARTING, machine.runState.value)
        machine.handleToggleAction()
        assertFalse(machine.isRunRequested)
        testScheduler.runCurrent()
        host.assertDown()
        assertEquals(0, host.setupCalls)
        machine.handleStopAction()
        machine.handleStartAction().await()
        assertEquals(1, host.system.listenerStarts)
    }

    @Test
    fun `a rejected missing or erroneous reply releases only the unanswered offer`() = runTest {
        for (reason in 0..2) {
            val host = FakeHost(backgroundScope)
            val wire = wire(host)
            host.machine.handleStartAction()
            wire.answer(if (reason == 0) null else false, error = reason == 2)
            testScheduler.runCurrent()
            host.assertDown()
            assertNull(wire.command("take", 1).await())
            host.machine.handleStartAction()
            host.machine.handleStopAction()
            host.machine.handleStartAction()
            wire.answer(false, 1)
            testScheduler.runCurrent()
            assertEquals(0L, wire.command("take", 2).await())
            wire.answer(false, 2)
            wire.command("start", 2, options = vpnOptions()).await()
            assertEquals(1, host.system.listenerStarts)
        }
    }

    @Test
    fun `detach withdraws only that channel before submission even when revisions repeat`() = runTest {
        for (step in 0..4) {
            val host = FakeHost(backgroundScope)
            val first = wire(host)
            val old = requireNotNull(host.channel)
            host.machine.handleStartAction()
            if (step > 0) assertEquals(0L, first.command("take", 1).await())
            if (step == 4) first.command("pause", 2, 1).await()
            val answer = if (step in 2..3) first.command("start", 1, options = vpnOptions()) else null
            if (step == 3) answer!!.await()
            val original = host.runtime?.run
            old.detach()
            testScheduler.runCurrent()
            if (answer != null) {
                answer.await()
                assertEquals(RunState.STARTED, host.machine.runState.value)
                if (original != null) assertEquals(original, host.runtime?.run)
                continue
            }
            host.assertDown()
            val second = wire(host)
            host.machine.handleStartAction()
            assertEquals(0L, second.command("take", 1).await())
            old.detach()
            first.answer(false)
            testScheduler.runCurrent()
            second.command("start", 1, options = vpnOptions()).await()
            assertEquals(1, host.system.listenerStarts)
        }
    }

    @Test
    fun `detach after submission lets a cancelled permission settle in the host`() = runTest {
        val host = FakeHost(backgroundScope)
        val app = FakeApp(holdVpnPreparation = true)
        host.app = app
        val wire = wire(host)
        host.machine.handleStartAction()
        wire.command("take", 1).await()
        val result = wire.command("start", 1, options = vpnOptions())
        testScheduler.runCurrent()
        host.channel!!.detach()
        requireNotNull(app.held).settle(false)
        assertNull(result.await())
        host.assertDown()
        assertEquals(0, host.system.listenerStarts)
    }

    @Test
    fun `boot permission follows the selected snapshot before setup even if Flutter then attaches`() = runTest {
        for (vpn in listOf(true, false)) {
            val host = FakeHost(backgroundScope)
            host.vpnPermissionGranted = false
            host.storedSharedState = configuredState(!vpn)
            val selected = configuredState(vpn)
            host.machine.sync(selected)
            val app = FakeApp(notificationGranted = false)
            host.duringSetup = {
                host.app = app
                wire(host)
                host.machine.sync(configuredState(!vpn))
            }
            host.machine.handleBootCompleted().await()
            if (vpn) {
                host.assertDown()
                assertEquals(0, host.setupCalls)
                assertTrue(host.toasts.isEmpty())
            } else {
                assertEquals(1, host.setupCalls)
                assertEquals(selected.vpnOptions, host.runtime?.options)
                assertEquals(1, host.system.listenerStarts)
            }
            assertEquals(0, app.notifications)
        }
    }

    @Test
    fun `boot through Flutter uses only final options and stays silent through first pause`() = runTest {
        for (vpn in listOf(true, false)) for (paused in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            host.vpnPermissionGranted = false
            host.storedSharedState = configuredState(!vpn)
            host.machine.sync(configuredState(!vpn))
            val app = FakeApp()
            host.app = app
            val wire = wire(host)
            host.machine.handleBootCompleted()
            wire.command("take", 1).await()
            if (paused) {
                wire.command("pause", 2, 1).await()
                host.machine.handleBootCompleted()
                wire.command("resume", 3, 2).await()
            }
            val options = vpnOptions(vpn).copy(mtu = 1404)
            wire.command("start", if (paused) 3 else 1, options = options).await()
            assertEquals(0, host.setupCalls)
            assertEquals(0, app.notifications)
            assertEquals(0, app.localNetworkRequests)
            if (vpn) {
                host.assertDown()
                assertEquals(0, host.system.binds)
            } else assertEquals(options, host.runtime?.options)
        }
    }

    @Test
    fun `ordinary system starts replace pending boot but boot never replaces ordinary authorization`() = runTest {
        for (stage in 0..2) for (broadcast in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            host.vpnPermissionGranted = false
            val app = FakeApp(holdVpnPreparation = true)
            host.app = app
            val wire = wire(host)
            val machine = host.machine
            machine.handleBootCompleted()
            if (stage > 0) wire.command("take", 1).await()
            if (stage == 2) wire.command("pause", 2, 1).await()
            machine.handleBootCompleted()
            assertEquals(1, wire.outbound.size)
            if (broadcast) machine.handleBroadcast(BroadcastAction.VPN_START_REQUESTED) { null }
            else machine.handleStartAction()
            assertEquals(2, wire.outbound.size)
            assertNull(wire.command("resume", 3, 2).await())
            wire.command("start", 1, options = vpnOptions()).await()
            assertEquals(0L, wire.command("take", 4).await())
            val run = wire.command("start", 4, options = vpnOptions())
            testScheduler.runCurrent()
            machine.handleBootCompleted()
            machine.handleStartAction()
            assertEquals(2, wire.outbound.size)
            assertEquals(1, app.notifications)
            requireNotNull(app.held).settle(true)
            run.await()
            assertEquals(1, host.system.listenerStarts)
        }
    }

    @Test
    fun `a boot run needs ordinary authorization again after its first commit`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = wire(host)
        val app = FakeApp()
        host.app = app
        host.machine.handleBootCompleted()
        wire.command("take", 1).await()
        wire.command("start", 1, options = vpnOptions()).await()
        assertEquals(1, host.system.listenerStarts)
        assertEquals(0, app.notifications)
        wire.command("pause", 2, 1).await()
        host.vpnPermissionGranted = false
        wire.command("resume", 3, 2).await()
        wire.command("start", 3, options = vpnOptions()).await()
        assertEquals(1, app.notifications)
        assertEquals(RunState.STARTED, host.machine.runState.value)
    }

    @Test
    fun `late boot setup after stop cannot open a listener for the replacement`() = runTest {
        for (stop in listOf(true, false)) {
            val host = FakeHost(backgroundScope)
            val machine = host.machine
            lateinit var wire: ServiceWire
            host.duringSetup = {
                wire = wire(host)
                if (stop) machine.handleStopAction()
                machine.handleStartAction()
                assertEquals(0L, wire.command("take", 2).await())
            }
            machine.handleBootCompleted().await()
            assertEquals(0, host.system.listenerStarts)
            assertEquals(0, host.system.binds)
            assertNull(host.runtime)
            wire.command("start", 2, options = vpnOptions(false)).await()
            assertEquals(1, host.system.listenerStarts)
            assertFalse(requireNotNull(host.runtime).options.enable)
        }
    }

    @Test
    fun `rollback after native stop cannot cancel an untaken system start`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = wire(host)
        wire.command("claim", 1).await()
        host.machine.handleStopAction()
        host.machine.handleStartAction()
        assertNull(wire.command("rollback", 2, 1).await())
        assertEquals(0L, wire.command("take", 3).await())
        wire.command("start", 3, options = vpnOptions()).await()
        assertEquals(1, host.system.listenerStarts)
    }

    @Test
    fun `start and cancel acknowledge only after the host settles and carry no result`() = runTest {
        for (action in listOf("start", "cancel")) {
            val jobs = QueuedMain()
            val host = FakeHost(CoroutineScope(backgroundScope.coroutineContext + jobs))
            val wire = wire(host)
            wire.command("claim", 1).await()
            val options = vpnOptions().copy(mtu = 1400)
            val receipt = wire.command(action, 1, options = options)
            testScheduler.runCurrent()
            assertFalse(receipt.isCompleted)
            assertFalse(host.machine.changes.value!!.settled)
            jobs.drain()
            assertNull(receipt.await())
            val observed = host.machine.changes.value!!
            assertTrue(observed.settled)
            if (action == "start") {
                assertEquals(options, observed.actual?.options)
                assertEquals(1, host.system.listenerStarts)
            } else {
                host.assertDown()
                assertEquals(1, host.system.listenerStops)
                assertEquals(0, host.system.listenerStarts)
            }
        }
    }

    @Test
    fun `late start and cancel acknowledgements leave the replacement run alone`() = runTest {
        for (action in listOf("start", "cancel")) {
            val replies = QueuedMain()
            val host = FakeHost(backgroundScope)
            val wire = wire(host, CoroutineScope(backgroundScope.coroutineContext + replies))
            wire.command("claim", 1).await()
            val old = wire.command(action, 1, options = vpnOptions())
            testScheduler.runCurrent()
            assertFalse(old.isCompleted)
            assertTrue(host.machine.changes.value!!.settled)
            wire.command("claim", 2).await()
            val options = vpnOptions(false).copy(mtu = 1400)
            val next = wire.command("start", 2, options = options)
            testScheduler.runCurrent()
            val live = requireNotNull(host.runtime)
            replies.runNewest()
            assertNull(next.await())
            assertFalse(old.isCompleted)
            replies.drain()
            assertNull(old.await())
            assertEquals(live.run, host.runtime?.run)
            assertEquals(options, host.machine.changes.value!!.actual?.options)
            assertEquals(2, host.machine.changes.value!!.owner)
            assertEquals(if (action == "start") 2 else 1, host.system.listenerStarts)
        }
    }

    @Test
    fun `only the conditional restart reports whether it replaced the run`() = runTest {
        val host = FakeHost(backgroundScope)
        val wire = wire(host)
        wire.command("claim", 1).await()
        wire.command("start", 1, options = vpnOptions()).await()
        val old = requireNotNull(host.runtime).run
        val options = vpnOptions().copy(mtu = 1400)
        wire.call("syncState", Gson().toJson(configuredState().copy(vpnOptions = options))).await()
        val args = mapOf<String, Any>("expected" to 1, "revision" to 2,
            "generation" to old.generation, "serial" to old.serial)
        assertEquals(0L, wire.call("restart", args).await())
        assertTrue(old != host.runtime?.run)
        assertEquals(options, host.machine.changes.value!!.actual?.options)
        assertNull(wire.call("restart", args + ("revision" to 3)).await())
        assertEquals(2, host.system.listenerStarts)
    }

    @Test
    fun `stop withdraws an unbound preparation before the options arrive`() = runTest {
        for (take in listOf(false, true)) {
            val host = FakeHost(backgroundScope)
            val wire = wire(host)
            if (take) host.machine.handleStartAction()
            assertEquals(0L, wire.command(if (take) "take" else "claim", 1).await())
            host.machine.handleStopAction().await()
            val result = wire.command("start", 1, options = vpnOptions()).await()
            assertEquals(0, host.system.listenerStarts)
            assertEquals(0, host.system.binds)
            assertNull(result)
            host.assertDown()
        }
    }
}
