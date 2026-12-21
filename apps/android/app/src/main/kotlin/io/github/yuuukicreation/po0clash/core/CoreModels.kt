package io.github.yuuukicreation.po0clash.core

enum class Platform { MAC_OS, WINDOWS, ANDROID }
enum class Mode { RULE, GLOBAL, DIRECT }
enum class RouteMode { SYSTEM_PROXY, TUN }
enum class Change { STATUS, PROFILES, GROUPS, WHITELIST }
enum class ProfileKind { SUBSCRIPTION, LINKS, FILE }
enum class WhitelistKind { PO0, GGY }
enum class WhitelistOutcome { APPLIED, NOT_APPLIED, DISABLED, REJECTED, ERROR }
enum class RestoreScope { ALL, PROFILES }
enum class RestoreStrategy { COMPATIBLE, OVERRIDE }
enum class ProviderKind { PROXY, RULE }
enum class LogLevel { DEBUG, INFO, WARNING, ERROR, SILENT }
enum class FindProcessMode { OFF, STRICT, ALWAYS }
enum class TunStack { SYSTEM, GVISOR, MIXED }
enum class GeodataLoader { STANDARD, MEMCONSERVATIVE }
enum class DnsMode { NORMAL, FAKE_IP, REDIR_HOST }
enum class OverrideMode { STANDARD, SCRIPT, CUSTOM }
enum class ThemeMode { SYSTEM, LIGHT, DARK }
enum class SchemeVariant { TONAL_SPOT, FIDELITY, MONOCHROME, NEUTRAL, VIBRANT, EXPRESSIVE, CONTENT, RAINBOW, FRUIT_SALAD }
enum class ProxiesLayout { TABS, LIST }
enum class ProxiesSort { PROFILE, DELAY, NAME }
enum class ProxiesDensity { LOOSE, STANDARD, TIGHT }
enum class ProxyTileStyle { DETAILED, COMPACT, MINIMAL }
enum class GroupIconStyle { STANDARD, ICON_ONLY, HIDDEN }
enum class DashboardCard { CURRENT_NODE, SPEED, MODE, TAKEOVER, WHITELIST, TRAFFIC, CONNECTIONS, MEMORY, INTRANET_IP, SUBSCRIPTION, EXIT_IP }
enum class AccessControlMode { REJECT_SELECTED, ACCEPT_SELECTED }
enum class AppSort { UNSORTED, NAME, INSTALL_TIME }
enum class ExitKind { CRASHED, STOPPED, OTHER }
enum class LaunchRecovery { NORMAL, INTERRUPTED, CLEAR_PROFILE }
enum class IpType { RESIDENTIAL, MOBILE, BUSINESS, HOSTING }

sealed class EngineState {
    data object Stopped : EngineState()
    data object Starting : EngineState()
    data object Running : EngineState()
    data class Failed(val message: String) : EngineState()
}

data class CoreOptions(
    val dataDir: String,
    val platform: Platform = Platform.ANDROID,
    val mihomoPath: String? = null,
    val legacyPrefs: String? = null,
    val legacyDatabase: String? = null,
    val appVersion: String = "0.1.0",
)

data class Status(
    val engine: EngineState = EngineState.Stopped,
    val mode: Mode = Mode.RULE,
    val routeMode: RouteMode = RouteMode.TUN,
    val profileId: String? = null,
    val currentNode: String? = null,
)

data class Traffic(val up: ULong = 0u, val down: ULong = 0u)
data class Release(val version: String, val url: String, val notes: String)
data class ExitIp(val ip: String, val country: String? = null)
data class IntranetIp(val ip: String, val `interface`: String? = null)
data class IpQuality(
    val ip: String,
    val kind: IpType? = null,
    val organization: String? = null,
    val asn: UInt? = null,
    val isProxy: Boolean = false,
    val isVpn: Boolean = false,
    val isTor: Boolean = false,
    val isAbuser: Boolean = false,
)
data class Usage(val upload: ULong = 0u, val download: ULong = 0u, val total: ULong = 0u, val expire: Long? = null)

data class Profile(
    val id: String,
    val name: String,
    val kind: ProfileKind,
    val url: String? = null,
    val updatedAt: Long? = null,
    val usage: Usage? = null,
    val selected: Boolean = false,
    val autoUpdate: Boolean = false,
    val updateHours: UInt = 12u,
)

data class ProfileEdit(
    val name: String,
    val url: String? = null,
    val autoUpdate: Boolean = false,
    val updateHours: UInt = 12u,
)

data class ImportResult(val profile: Profile, val added: UInt)
data class Node(val name: String, val kind: String, val delay: UInt? = null)
data class ProxyGroup(
    val name: String,
    val kind: String,
    val selectable: Boolean,
    val now: String? = null,
    val nodes: List<Node> = emptyList(),
    val icon: String? = null,
)

data class WhitelistResult(
    val outcome: WhitelistOutcome,
    val ip: String? = null,
    val message: String? = null,
    val at: Long = 0L,
)

data class WhitelistEntry(
    val id: String,
    val kind: WhitelistKind,
    val name: String,
    val label: String,
    val slot: UByte? = null,
    val intervalSecs: UInt = 5u,
    val result: WhitelistResult? = null,
)

data class WhitelistState(val enabled: Boolean = true, val entries: List<WhitelistEntry> = emptyList())

data class Connection(
    val id: String,
    val network: String,
    val inbound: String,
    val host: String,
    val destination: String,
    val source: String,
    val process: String? = null,
    val processPath: String? = null,
    val rule: String = "",
    val rulePayload: String = "",
    val chains: List<String> = emptyList(),
    val upload: ULong = 0u,
    val download: ULong = 0u,
    val start: Long = 0L,
)

data class Connections(val uploadTotal: ULong = 0u, val downloadTotal: ULong = 0u, val items: List<Connection> = emptyList())
data class LogEntry(val level: LogLevel, val message: String, val at: Long)
data class Provider(
    val name: String,
    val kind: ProviderKind,
    val vehicle: String,
    val behavior: String? = null,
    val count: UInt = 0u,
    val updatedAt: Long? = null,
    val usage: Usage? = null,
)

data class DnsAnswer(
    val name: String,
    val recordType: String,
    val data: String,
    val fakeIp: Boolean = false,
)

data class RuleMatch(
    val host: String,
    val destinationIp: String = "",
    val resolved: Boolean = false,
    val ruleIndex: Int = -1,
    val ruleType: String = "MATCH",
    val rulePayload: String = "",
    val proxy: String = "DIRECT",
    val chains: List<String> = emptyList(),
    val mode: String = "rule",
    val matchFallback: Boolean = false,
    val dnsAnswers: List<DnsAnswer>? = null,
)

data class ProfileParts(
    val groups: List<String> = emptyList(),
    val rules: List<String> = emptyList(),
)

data class GeoFile(val name: String, val size: ULong? = null, val modified: Long? = null)

data class ProfileOverride(
    val mode: OverrideMode = OverrideMode.STANDARD,
    val addedRules: List<String> = emptyList(),
    val disabledGlobalRules: List<String> = emptyList(),
    val matchTarget: String? = null,
    val scriptId: String? = null,
    val customGroups: String = "",
    val customRules: List<String> = emptyList(),
)

data class Script(val id: String, val name: String, val content: String)
data class ShareNode(val name: String, val kind: String)
data class License(val name: String, val version: String, val license: String, val url: String)
data class LastExit(val kind: ExitKind, val atMs: Long)
data class LaunchCheck(val recovery: LaunchRecovery = LaunchRecovery.NORMAL, val profileName: String? = null)

data class GeoxUrl(
    val geoip: String = "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat",
    val geosite: String = "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat",
    val mmdb: String = "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/country.mmdb",
    val asn: String = "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb",
)

data class FallbackFilter(
    val geoip: Boolean = true,
    val geoipCode: String = "CN",
    val geosite: List<String> = emptyList(),
    val ipcidr: List<String> = listOf("240.0.0.0/4"),
    val domain: List<String> = listOf("+.google.com", "+.facebook.com", "+.youtube.com"),
)

data class DnsOptions(
    val enable: Boolean = true,
    val listen: String = "",
    val preferH3: Boolean = false,
    val useHosts: Boolean = true,
    val useSystemHosts: Boolean = true,
    val respectRules: Boolean = false,
    val ipv6: Boolean = false,
    val enhancedMode: DnsMode = DnsMode.FAKE_IP,
    val fakeIpRange: String = "198.18.0.1/16",
    val fakeIpFilter: List<String> = listOf("*.lan", "*.local", "localhost"),
    val defaultNameserver: List<String> = listOf("223.5.5.5", "119.29.29.29"),
    val nameserver: List<String> = listOf("https://dns.alidns.com/dns-query", "https://doh.pub/dns-query"),
    val fallback: List<String> = emptyList(),
    val proxyServerNameserver: List<String> = listOf("https://doh.pub/dns-query"),
    val nameserverPolicy: Map<String, String> = emptyMap(),
    val fallbackFilter: FallbackFilter = FallbackFilter(),
)

data class EngineOptions(
    val mixedPort: UShort = 7894u,
    val socksPort: UShort = 0u,
    val httpPort: UShort = 0u,
    val allowLan: Boolean = false,
    val authentication: List<String> = emptyList(),
    val logLevel: LogLevel = LogLevel.INFO,
    val ipv6: Boolean = false,
    val unifiedDelay: Boolean = true,
    val tcpConcurrent: Boolean = true,
    val findProcessMode: FindProcessMode = FindProcessMode.STRICT,
    val keepAliveInterval: UInt = 0u,
    val interfaceName: String = "",
    val testUrl: String = "https://www.gstatic.com/generate_204",
    val userAgent: String = "",
    val hosts: Map<String, String> = emptyMap(),
    val externalController: Boolean = false,
    val tunStack: TunStack? = TunStack.MIXED,
    val tunRouteAddress: List<String> = emptyList(),
    val tunDnsHijack: List<String> = listOf("any:53"),
    val geodataLoader: GeodataLoader = GeodataLoader.MEMCONSERVATIVE,
    val geoAutoUpdate: Boolean = false,
    val geoUpdateInterval: UInt = 24u,
    val geoxUrl: GeoxUrl = GeoxUrl(),
    val overrideDns: Boolean = false,
    val dns: DnsOptions = DnsOptions(),
    val addedRules: List<String> = emptyList(),
    val bypassDomains: List<String> = emptyList(),
    val appendSystemDns: Boolean = false,
    val autoSetSystemDns: Boolean = true,
)

data class AndroidVpnOptions(
    val allowBypass: Boolean = false,
    val systemProxy: Boolean = false,
    val ipv6: Boolean = true,
)

data class AccessControl(
    val enabled: Boolean = false,
    val mode: AccessControlMode = AccessControlMode.REJECT_SELECTED,
    val accepted: List<String> = emptyList(),
    val rejected: List<String> = emptyList(),
    val sort: AppSort = AppSort.UNSORTED,
    val hideSystemApps: Boolean = true,
    val hideOfflineApps: Boolean = true,
)

data class WebDav(val url: String = "", val user: String = "", val password: String = "", val fileName: String = "po0-clash-backup.zip")

data class AppSettings(
    val themeMode: ThemeMode = ThemeMode.SYSTEM,
    val themeColor: UInt = 0xFF0064E0u,
    val themeColors: List<UInt> = listOf(0xFF0064E0u, 0xFF24694Cu, 0xFF5856D6u, 0xFFAF52DEu, 0xFFFF2D55u, 0xFFFF9500u, 0xFF34C759u, 0xFF30B0C7u, 0xFF8E8E93u),
    val pureBlack: Boolean = false,
    val schemeVariant: SchemeVariant = SchemeVariant.FIDELITY,
    val textScale: UShort? = null,
    val language: String? = null,
    val launchAtLogin: Boolean = false,
    val silentLaunch: Boolean = false,
    val autoConnect: Boolean = false,
    val minimizeOnClose: Boolean = true,
    val hideFromRecents: Boolean = false,
    val pageAnimation: Boolean = true,
    val showNavLabels: Boolean = true,
    val captureLogs: Boolean = false,
    val closeConnectionsOnSwitch: Boolean = true,
    val onlyProxyTraffic: Boolean = false,
    val notificationStopButton: Boolean = true,
    val autoCheckUpdate: Boolean = true,
    val checkCertificate: Boolean = true,
    val traySpeed: Boolean = true,
    val crashReports: Boolean = false,
    val crashReportsAsked: Boolean = false,
    val disclaimerAccepted: Boolean = true,
    val developerMode: Boolean = false,
    val proxiesLayout: ProxiesLayout = ProxiesLayout.TABS,
    val proxiesSort: ProxiesSort = ProxiesSort.PROFILE,
    val proxiesDensity: ProxiesDensity = ProxiesDensity.STANDARD,
    val proxyTileStyle: ProxyTileStyle = ProxyTileStyle.DETAILED,
    val groupIconStyle: GroupIconStyle = GroupIconStyle.STANDARD,
    val dashboardCards: List<DashboardCard> = DashboardCard.entries,
    val excludedSsids: List<String> = emptyList(),
    val androidVpn: AndroidVpnOptions = AndroidVpnOptions(),
    val accessControl: AccessControl = AccessControl(),
    val webdav: WebDav? = null,
    val restoreStrategy: RestoreStrategy = RestoreStrategy.COMPATIBLE,
)

interface CoreListener {
    fun onChange(change: Change)
}
