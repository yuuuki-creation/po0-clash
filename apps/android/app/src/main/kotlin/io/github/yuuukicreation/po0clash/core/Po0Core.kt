package io.github.yuuukicreation.po0clash.core

import android.util.Base64
import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import org.json.JSONArray
import org.json.JSONObject

private interface Po0GoNative : Library {
    fun interface ChangeCb : Callback {
        fun invoke(ctx: Pointer?, change: Pointer?)
    }

    fun po0_open(optionsJson: String, cb: ChangeCb?, ctx: Pointer?): Pointer?
    fun po0_call(handle: Long, method: String, paramsJson: String): Pointer?
    fun po0_close(handle: Long)
    fun po0_free(ptr: Pointer?)

    companion object {
        val INSTANCE: Po0GoNative = Native.load("po0core", Po0GoNative::class.java)
    }
}

class CoreException(message: String) : RuntimeException(message)

class Po0Core(options: CoreOptions) : AutoCloseable {
    @Volatile
    private var listener: CoreListener? = null
    private val cb = Po0GoNative.ChangeCb { _, ptr ->
        val name = ptr?.getString(0, "UTF-8") ?: return@ChangeCb
        val change = when (name) {
            "status" -> Change.STATUS
            "profiles" -> Change.PROFILES
            "groups" -> Change.GROUPS
            "whitelist" -> Change.WHITELIST
            else -> return@ChangeCb
        }
        listener?.onChange(change)
    }
    private val handle: Long

    init {
        val opts = JSONObject()
            .put("dataDir", options.dataDir)
            .put("mihomoPath", options.mihomoPath ?: JSONObject.NULL)
            .put("appVersion", options.appVersion)
        val raw = takeString(Po0GoNative.INSTANCE.po0_open(opts.toString(), cb, null))
        val env = JSONObject(raw)
        if (env.has("error") && !env.isNull("error")) {
            throw CoreException(env.getString("error"))
        }
        handle = env.getJSONObject("result").getLong("handle")
    }

    fun setListener(listener: CoreListener?) {
        this.listener = listener
    }

    private fun takeString(ptr: Pointer?): String {
        if (ptr == null) throw CoreException("po0core returned null")
        return try {
            ptr.getString(0, "UTF-8")
        } finally {
            Po0GoNative.INSTANCE.po0_free(ptr)
        }
    }

    private fun callRaw(method: String, params: JSONObject? = null): Any? {
        val raw = takeString(Po0GoNative.INSTANCE.po0_call(handle, method, params?.toString() ?: "null"))
        val env = JSONObject(raw)
        if (env.has("error") && !env.isNull("error")) {
            throw CoreException(env.getString("error"))
        }
        return if (env.has("result") && !env.isNull("result")) env.get("result") else null
    }

    fun status(): Status {
        val o = callRaw("status") as JSONObject
        val eng = o.getJSONObject("engine")
        val state = when (eng.optString("state")) {
            "running" -> EngineState.Running
            "starting" -> EngineState.Starting
            "failed" -> EngineState.Failed(eng.optString("message", "engine failed"))
            else -> EngineState.Stopped
        }
        val mode = when (o.optString("mode")) {
            "global" -> Mode.GLOBAL
            "direct" -> Mode.DIRECT
            else -> Mode.RULE
        }
        val route = if (o.optString("routeMode") == "tun") RouteMode.TUN else RouteMode.SYSTEM_PROXY
        return Status(
            engine = state,
            mode = mode,
            routeMode = route,
            profileId = o.optString("profileId").ifEmpty { null },
            currentNode = o.optString("currentNode").ifEmpty { null },
        )
    }

    fun start(tunFd: Int?) {
        val p = JSONObject()
        if (tunFd != null) p.put("tunFd", tunFd)
        callRaw("start", p)
    }

    fun stop() {
        callRaw("stop")
    }

    fun pause() {
        callRaw("pause")
    }

    fun setActive(active: Boolean) {
        callRaw("setActive", JSONObject().put("active", active))
    }

    fun requestConnection() {
        callRaw("requestConnection")
    }

    fun wasConnected(): Boolean = (callRaw("wasConnected") as? Boolean) == true
    fun launchStarted(lastExit: LastExit?): LaunchCheck {
        val o = callRaw("launchStarted") as? JSONObject ?: return LaunchCheck()
        val rec = when (o.optString("recovery")) {
            "interrupted" -> LaunchRecovery.INTERRUPTED
            "crashed" -> LaunchRecovery.CLEAR_PROFILE
            else -> LaunchRecovery.NORMAL
        }
        return LaunchCheck(recovery = rec)
    }

    fun launchFinished() {
        callRaw("launchFinished")
    }

    fun mixedProxyPort(): UShort = ((callRaw("mixedProxyPort") as? Number)?.toInt() ?: 7894).toUShort()

    fun traffic(): Traffic {
        val o = callRaw("traffic") as? JSONObject ?: return Traffic()
        return Traffic(o.optLong("up", 0).toULong(), o.optLong("down", 0).toULong())
    }

    fun exitIp(): ExitIp {
        val o = callRaw("exitIp") as JSONObject
        return ExitIp(o.optString("ip"), o.optString("country").ifEmpty { null })
    }

    fun setMode(mode: Mode) {
        callRaw("setMode", JSONObject().put("mode", mode.name.lowercase()))
    }

    fun profiles(): List<Profile> {
        val arr = callRaw("profiles") as? JSONArray ?: return emptyList()
        return List(arr.length()) { i -> parseProfile(arr.getJSONObject(i)) }
    }

    fun addSubscription(url: String): Profile =
        parseProfile(callRaw("addSubscription", JSONObject().put("url", url)) as JSONObject)

    fun updateProfile(id: String): Profile =
        parseProfile(callRaw("updateProfile", JSONObject().put("id", id)) as JSONObject)

    fun removeProfile(id: String) {
        callRaw("removeProfile", JSONObject().put("id", id))
    }

    fun selectProfile(id: String) {
        callRaw("selectProfile", JSONObject().put("id", id))
    }

    fun importLinks(text: String): ImportResult {
        val o = callRaw("importLinks", JSONObject().put("name", "导入节点").put("text", text)) as JSONObject
        return ImportResult(parseProfile(o.getJSONObject("profile")), o.optInt("added", 0).toUInt())
    }

    fun importFile(name: String, content: String): Profile =
        parseProfile(callRaw("importFile", JSONObject().put("name", name).put("content", content)) as JSONObject)

    fun editProfile(id: String, edit: ProfileEdit): Profile {
        val e = JSONObject()
            .put("name", edit.name)
            .put("url", edit.url ?: JSONObject.NULL)
            .put("autoUpdate", edit.autoUpdate)
            .put("updateHours", edit.updateHours.toInt())
        return parseProfile(callRaw("editProfile", JSONObject().put("id", id).put("edit", e)) as JSONObject)
    }

    fun profileContent(id: String): String =
        (callRaw("profileContent", JSONObject().put("id", id)) as? String).orEmpty()

    fun previewConfig(id: String): String = profileContent(id)

    fun shareNodes(id: String): List<ShareNode> = emptyList()

    fun groups(): List<ProxyGroup> {
        val arr = callRaw("groups") as? JSONArray ?: return emptyList()
        return List(arr.length()) { i ->
            val g = arr.getJSONObject(i)
            val nodesArr = g.optJSONArray("nodes") ?: JSONArray()
            val nodes = List(nodesArr.length()) { j ->
                val n = nodesArr.getJSONObject(j)
                val delay = if (n.has("delay") && !n.isNull("delay")) n.getInt("delay").toUInt() else null
                Node(n.getString("name"), n.optString("kind", "Proxy"), delay)
            }
            ProxyGroup(
                name = g.getString("name"),
                kind = g.optString("kind", "Selector"),
                selectable = g.optBoolean("selectable", false),
                now = g.optString("now").ifEmpty { null },
                nodes = nodes,
                icon = g.optString("icon").ifEmpty { null },
            )
        }
    }

    fun selectNode(group: String, node: String) {
        callRaw("selectNode", JSONObject().put("group", group).put("node", node))
    }

    fun testNodeDelay(node: String): UInt =
        ((callRaw("testNodeDelay", JSONObject().put("node", node)) as? Number)?.toInt() ?: 0).toUInt()

    fun whitelist(): WhitelistState {
        val o = callRaw("whitelist") as? JSONObject ?: return WhitelistState()
        val arr = o.optJSONArray("entries") ?: JSONArray()
        val list = List(arr.length()) { i ->
            val e = arr.getJSONObject(i)
            val resObj = e.optJSONObject("result")
            val res = resObj?.let { r ->
                val outcome = when (r.optString("outcome")) {
                    "applied" -> WhitelistOutcome.APPLIED
                    "notApplied" -> WhitelistOutcome.NOT_APPLIED
                    "disabled" -> WhitelistOutcome.DISABLED
                    "rejected" -> WhitelistOutcome.REJECTED
                    else -> WhitelistOutcome.ERROR
                }
                WhitelistResult(outcome, r.optString("ip").ifEmpty { null }, r.optString("message").ifEmpty { null }, r.optLong("at"))
            }
            val slot = if (e.has("slot") && !e.isNull("slot")) e.getInt("slot").toUByte() else null
            WhitelistEntry(
                id = e.getString("id"),
                kind = if (e.optString("kind") == "ggy") WhitelistKind.GGY else WhitelistKind.PO0,
                name = e.optString("name"),
                label = e.optString("label"),
                slot = slot,
                intervalSecs = e.optInt("intervalSecs", 5).toUInt(),
                result = res,
            )
        }
        return WhitelistState(o.optBoolean("enabled", true), list)
    }

    fun setWhitelistEnabled(enabled: Boolean) {
        callRaw("setWhitelistEnabled", JSONObject().put("enabled", enabled))
    }

    fun addWhitelistEntries(text: String, name: String, slot: UByte?, intervalSecs: UInt): List<WhitelistEntry> {
        val p = JSONObject()
            .put("text", text)
            .put("name", name)
            .put("intervalSecs", intervalSecs.toInt())
        if (slot != null) p.put("slot", slot.toInt())
        callRaw("addWhitelistEntries", p)
        return whitelist().entries
    }

    fun updateWhitelistEntry(id: String, name: String, text: String?, slot: UByte?, intervalSecs: UInt) {
        val p = JSONObject()
            .put("id", id)
            .put("name", name)
            .put("clearSlot", slot == null)
            .put("intervalSecs", intervalSecs.toInt())
        if (text != null) p.put("text", text)
        if (slot != null) p.put("slot", slot.toInt())
        callRaw("updateWhitelistEntry", p)
    }

    fun removeWhitelistEntry(id: String) {
        callRaw("removeWhitelistEntry", JSONObject().put("id", id))
    }

    fun whitelistNow() {
        callRaw("whitelistNow")
    }

    fun networkChanged() {
        callRaw("networkChanged")
    }

    fun connections(): Connections {
        val o = callRaw("connections") as? JSONObject ?: return Connections()
        val arr = o.optJSONArray("items") ?: JSONArray()
        val items = List(arr.length()) { i ->
            val c = arr.getJSONObject(i)
            val chainsArr = c.optJSONArray("chains") ?: JSONArray()
            val chains = List(chainsArr.length()) { j -> chainsArr.getString(j) }
            Connection(
                id = c.optString("id"),
                network = c.optString("network"),
                inbound = c.optString("inbound"),
                host = c.optString("host"),
                destination = c.optString("destination"),
                source = c.optString("source"),
                process = c.optString("process").ifEmpty { null },
                processPath = c.optString("processPath").ifEmpty { null },
                rule = c.optString("rule"),
                rulePayload = c.optString("rulePayload"),
                chains = chains,
                upload = c.optLong("upload").toULong(),
                download = c.optLong("download").toULong(),
                start = c.optLong("start"),
            )
        }
        return Connections(o.optLong("uploadTotal").toULong(), o.optLong("downloadTotal").toULong(), items)
    }

    fun closeConnection(id: String) {
        callRaw("closeConnection", JSONObject().put("id", id))
    }

    fun closeAllConnections() {
        callRaw("closeAllConnections")
    }

    fun logs(): List<LogEntry> {
        val arr = callRaw("logs") as? JSONArray ?: return emptyList()
        return List(arr.length()) { i ->
            val l = arr.getJSONObject(i)
            val lvl = when (l.optString("type").lowercase()) {
                "debug" -> LogLevel.DEBUG
                "warning", "warn" -> LogLevel.WARNING
                "error", "err" -> LogLevel.ERROR
                "silent" -> LogLevel.SILENT
                else -> LogLevel.INFO
            }
            LogEntry(lvl, l.optString("payload"), l.optLong("at"))
        }
    }

    fun clearLogs() {
        callRaw("clearLogs")
    }

    fun matchRule(input: String): RuleMatch {
        val o = callRaw("matchRule", JSONObject().put("input", input)) as JSONObject
        val arr = o.optJSONArray("chains") ?: JSONArray()
        return RuleMatch(
            host = o.optString("host"),
            ruleType = o.optString("ruleType"),
            rulePayload = o.optString("rulePayload"),
            proxy = o.optString("proxy"),
            chains = List(arr.length()) { arr.getString(it) },
            mode = o.optString("mode"),
            matchFallback = o.optBoolean("matchFallback"),
        )
    }

    fun appSettings(): AppSettings = AppSettings()
    fun setAppSettings(settings: AppSettings) {
        val p = JSONObject()
            .put("themeMode", settings.themeMode.name.lowercase())
            .put("themeColor", settings.themeColor.toLong())
            .put("language", settings.language ?: "system")
            .put("autoConnect", settings.autoConnect)
            .put("autoCheckUpdate", settings.autoCheckUpdate)
        callRaw("setAppSettings", p)
    }

    fun engineOptions(): EngineOptions = EngineOptions()
    fun setEngineOptions(options: EngineOptions) {
        val p = JSONObject()
            .put("mixedPort", options.mixedPort.toInt())
            .put("allowLan", options.allowLan)
            .put("unifiedDelay", options.unifiedDelay)
            .put("tcpConcurrent", options.tcpConcurrent)
            .put("overrideDns", options.overrideDns)
        callRaw("setEngineOptions", p)
    }

    fun geoFiles(): List<GeoFile> {
        val arr = callRaw("geoFiles") as? JSONArray ?: return emptyList()
        return List(arr.length()) { i ->
            val g = arr.getJSONObject(i)
            GeoFile(
                name = g.getString("name"),
                size = if (g.has("size") && !g.isNull("size")) g.getLong("size").toULong() else null,
                modified = if (g.has("modified") && !g.isNull("modified")) g.getLong("modified") else null,
            )
        }
    }

    fun updateGeo() {
        callRaw("updateGeo")
    }

    fun backup(): ByteArray {
        val b64 = callRaw("backup") as String
        return Base64.decode(b64, Base64.DEFAULT)
    }

    fun restore(data: ByteArray, scope: RestoreScope) {
        val p = JSONObject()
            .put("dataBase64", Base64.encodeToString(data, Base64.NO_WRAP))
            .put("scope", if (scope == RestoreScope.PROFILES) "profiles" else "all")
        callRaw("restore", p)
    }

    fun checkUpdate(): Release? {
        val o = callRaw("checkUpdate") as? JSONObject ?: return null
        return Release(o.optString("version"), o.optString("url"), o.optString("notes"))
    }

    fun licenses(): List<License> {
        val arr = callRaw("licenses") as? JSONArray ?: return emptyList()
        return List(arr.length()) { i ->
            val l = arr.getJSONObject(i)
            License(l.optString("name"), l.optString("version"), l.optString("license"), l.optString("url"))
        }
    }

    fun profileOverride(id: String): ProfileOverride = ProfileOverride()
    fun setProfileOverride(id: String, overrides: ProfileOverride) {
        callRaw("setProfileOverride", JSONObject().put("id", id).put("override", JSONObject().put("enabled", true)))
    }
    fun profileGroupsAndRules(id: String): ProfileParts {
        val o = callRaw("profileGroupsAndRules", JSONObject().put("id", id)) as? JSONObject ?: return ProfileParts()
        val gs = o.optJSONArray("groups")?.let { a -> List(a.length()) { a.getString(it) }.joinToString("\n") } ?: o.optString("groups", "")
        val rs = o.optJSONArray("rules")?.let { a -> List(a.length()) { a.getString(it) } } ?: emptyList()
        return ProfileParts(gs, rs)
    }
    fun scripts(): List<Script> = emptyList()
    fun saveScript(script: Script): Script = script
    fun removeScript(id: String) { callRaw("removeScript", JSONObject().put("id", id)) }
    fun renameShareNode(id: String, name: String, newName: String) {}
    fun removeShareNode(id: String, name: String) {}
    fun reorderProfiles(ids: List<String>) {
        callRaw("reorderProfiles", JSONObject().put("ids", JSONArray(ids)))
    }
    fun providers(): List<Provider> = emptyList()
    fun updateProvider(kind: ProviderKind, name: String) {
        callRaw("updateProvider", JSONObject().put("kind", kind.name.lowercase()).put("name", name))
    }
    fun requests(): List<Connection> = connections().items
    fun clearRequests() { callRaw("clearRequests") }
    fun addTestLogs() { callRaw("addTestLogs") }
    fun pruneCache(): UInt = ((callRaw("pruneCache") as? Number)?.toInt() ?: 0).toUInt()
    fun clearData() { callRaw("clearData") }
    fun exportDiagnostics(path: String) { callRaw("exportDiagnostics", JSONObject().put("path", path)) }
    fun intranetIp(): IntranetIp? {
        val o = callRaw("intranetIp") as? JSONObject ?: return null
        return IntranetIp(o.optString("ip"), o.optString("interface").ifEmpty { null })
    }
    fun trafficHistory(): List<Traffic> {
        val arr = callRaw("trafficHistory") as? JSONArray ?: return emptyList()
        return List(arr.length()) { i ->
            val o = arr.getJSONObject(i)
            Traffic(o.optLong("up", 0).toULong(), o.optLong("down", 0).toULong())
        }
    }
    fun memory(): ULong = ((callRaw("memory") as? Number)?.toLong() ?: 0L).toULong()
    fun ipQuality(ip: String, force: Boolean = false): IpQuality = IpQuality(ip)
    fun checkWebdav(dav: WebDav) {
        callRaw("checkWebdav", JSONObject().put("url", dav.url).put("user", dav.user).put("password", dav.password).put("fileName", dav.fileName))
    }
    fun backupToWebdav() { callRaw("backupToWebdav") }
    fun restoreFromWebdav(scope: RestoreScope) {
        callRaw("restoreFromWebdav", JSONObject().put("scope", if (scope == RestoreScope.PROFILES) "profiles" else "all"))
    }
    fun flushDnsCache() { callRaw("flushDnsCache") }
    fun testDelay(group: String): ProxyGroup = groups().firstOrNull { it.name == group } ?: ProxyGroup(group, "Selector", true)

    fun shutdown() {
        Po0GoNative.INSTANCE.po0_close(handle)
    }

    override fun close() = shutdown()

    private fun parseProfile(o: JSONObject): Profile {
        val kind = when (o.optString("kind")) {
            "links" -> ProfileKind.LINKS
            "file" -> ProfileKind.FILE
            else -> ProfileKind.SUBSCRIPTION
        }
        val usage = o.optJSONObject("usage")?.let { u ->
            Usage(
                upload = u.optLong("upload").toULong(),
                download = u.optLong("download").toULong(),
                total = u.optLong("total").toULong(),
                expire = if (u.has("expire") && !u.isNull("expire")) u.getLong("expire") else null,
            )
        }
        return Profile(
            id = o.getString("id"),
            name = o.optString("name"),
            kind = kind,
            url = o.optString("url").ifEmpty { null },
            updatedAt = if (o.has("updatedAt") && !o.isNull("updatedAt")) o.getLong("updatedAt") else null,
            usage = usage,
            selected = o.optBoolean("selected"),
            autoUpdate = o.optBoolean("autoUpdate"),
            updateHours = o.optInt("updateHours", 12).toUInt(),
        )
    }
}
