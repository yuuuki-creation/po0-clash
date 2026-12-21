import Foundation
import Po0CoreC

public struct CoreError: LocalizedError, Sendable {
    public let message: String
    public var errorDescription: String? { message }
    public init(_ message: String) { self.message = message }
}

public struct CoreOptions: Codable, Sendable {
    public var dataDir: String
    public var mihomoPath: String?
    public var appVersion: String?

    public init(dataDir: String, mihomoPath: String? = nil, appVersion: String? = nil) {
        self.dataDir = dataDir
        self.mihomoPath = mihomoPath
        self.appVersion = appVersion
    }
}

public enum Mode: String, Codable, CaseIterable, Identifiable, Sendable {
    case rule
    case global
    case direct

    public var id: String { rawValue }
}

public enum RouteMode: String, Codable, CaseIterable, Identifiable, Sendable {
    case systemProxy
    case tun

    public var id: String { rawValue }
}

public struct EngineState: Codable, Equatable, Sendable {
    public var state: String // stopped, starting, running, failed
    public var message: String?

    public var isRunning: Bool { state == "running" }
    public var isStarting: Bool { state == "starting" }
    public var isOn: Bool { state == "running" || state == "starting" }
    public var isFailed: Bool { state == "failed" }
}

public struct Status: Codable, Equatable, Sendable {
    public var engine: EngineState
    public var mode: Mode
    public var routeMode: RouteMode
    public var profileId: String?
    public var currentNode: String?
    public var controller: String?
    public var coreVersion: String?
}

public struct Traffic: Codable, Equatable, Sendable {
    public var up: UInt64
    public var down: UInt64
}

public struct Release: Codable, Equatable, Sendable {
    public var version: String
    public var url: String
    public var notes: String
}

public struct ExitIP: Codable, Equatable, Sendable {
    public var ip: String
    public var country: String?
}

public struct IntranetIP: Codable, Equatable, Sendable {
    public var ip: String
    public var interface: String?
}

public struct Usage: Codable, Equatable, Sendable {
    public var upload: UInt64
    public var download: UInt64
    public var total: UInt64
    public var expire: Int64?

    public var used: UInt64 { upload + download }
    public var ratio: Double {
        guard total > 0 else { return 0 }
        return min(1.0, Double(used) / Double(total))
    }
}

public struct Profile: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var kind: String // subscription, links, file
    public var url: String?
    public var updatedAt: Int64?
    public var usage: Usage?
    public var selected: Bool
    public var autoUpdate: Bool
    public var updateHours: UInt32
    public var updateViaProxy: Bool?

    public var title: String { name.isEmpty ? id : name }
}

public struct ProfileEdit: Codable, Sendable {
    public var name: String
    public var url: String?
    public var autoUpdate: Bool
    public var updateHours: UInt32
    public var updateViaProxy: Bool

    public init(name: String, url: String?, autoUpdate: Bool, updateHours: UInt32, updateViaProxy: Bool) {
        self.name = name
        self.url = url
        self.autoUpdate = autoUpdate
        self.updateHours = updateHours
        self.updateViaProxy = updateViaProxy
    }
}

public struct ImportResult: Codable, Sendable {
    public var profile: Profile
    public var added: UInt32
}

public struct Node: Codable, Equatable, Identifiable, Sendable {
    public var name: String
    public var kind: String
    public var delay: UInt32?
    public var id: String { name }
}

public struct ProxyGroup: Codable, Equatable, Identifiable, Sendable {
    public var name: String
    public var kind: String
    public var selectable: Bool
    public var now: String?
    public var nodes: [Node]
    public var icon: String?
    public var id: String { name }
}

public struct WhitelistResult: Codable, Equatable, Sendable {
    public var outcome: String // applied, notApplied, disabled, rejected, error
    public var ip: String?
    public var message: String?
    public var at: Int64
}

public struct WhitelistEntry: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var kind: String // po0, ggy
    public var name: String
    public var label: String
    public var enabled: Bool
    public var slot: UInt8?
    public var intervalSecs: UInt32
    public var result: WhitelistResult?
}

public struct WhitelistState: Codable, Equatable, Sendable {
    public var enabled: Bool
    public var directIp: String?
    public var entries: [WhitelistEntry]
}

public struct Connection: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var network: String
    public var inbound: String
    public var host: String
    public var destination: String
    public var source: String
    public var process: String?
    public var processPath: String?
    public var rule: String
    public var rulePayload: String
    public var chains: [String]
    public var upload: UInt64
    public var download: UInt64
    public var start: Int64

    public var totalBytes: UInt64 { upload + download }
}

public struct Connections: Codable, Equatable, Sendable {
    public var uploadTotal: UInt64
    public var downloadTotal: UInt64
    public var items: [Connection]

    public init(uploadTotal: UInt64 = 0, downloadTotal: UInt64 = 0, items: [Connection] = []) {
        self.uploadTotal = uploadTotal
        self.downloadTotal = downloadTotal
        self.items = items
    }
}

public struct LogEntry: Codable, Equatable, Identifiable, Sendable {
    public var type: String
    public var payload: String
    public var at: Int64
    public var id: String { "\(at)-\(type)-\(payload.hashValue)" }
}

public struct Rule: Codable, Equatable, Identifiable, Sendable {
    public var type: String
    public var payload: String
    public var proxy: String
    public var id: String { "\(type)|\(payload)|\(proxy)" }
}

public struct RuleMatch: Codable, Equatable, Sendable {
    public var host: String
    public var destinationIp: String
    public var resolved: Bool
    public var ruleIndex: Int32
    public var ruleType: String
    public var rulePayload: String
    public var proxy: String
    public var chains: [String]
    public var mode: String
    public var matchFallback: Bool
}

public struct GeoFile: Codable, Equatable, Identifiable, Sendable {
    public var name: String
    public var size: UInt64?
    public var modified: Int64?
    public var id: String { name }
}

public struct ProfileOverride: Codable, Equatable, Sendable {
    public var mode: String
    public var enabled: Bool
    public var addedRules: [String]
    public var disabledGlobalRules: [String]
    public var matchTarget: String?
    public var scriptId: String?
    public var customGroups: String
    public var customRules: [String]

    public static let empty = ProfileOverride(
        mode: "standard", enabled: false, addedRules: [], disabledGlobalRules: [],
        matchTarget: nil, scriptId: nil, customGroups: "", customRules: []
    )
}

public struct Script: Codable, Equatable, Identifiable, Sendable {
    public var id: String
    public var name: String
    public var content: String

    public init(id: String = "", name: String, content: String) {
        self.id = id
        self.name = name
        self.content = content
    }
}

public struct License: Codable, Equatable, Identifiable, Sendable {
    public var name: String
    public var version: String
    public var license: String
    public var url: String
    public var id: String { name }
}

public struct LaunchCheck: Codable, Equatable, Sendable {
    public var recovery: String
    public var previous: Int64
}

public struct GeoxURL: Codable, Equatable, Sendable {
    public var geoip: String
    public var geosite: String
    public var mmdb: String
    public var asn: String
}

public struct FallbackFilter: Codable, Equatable, Sendable {
    public var geoip: Bool
    public var geoipCode: String
    public var geosite: [String]
    public var ipcidr: [String]
    public var domain: [String]
}

public struct DNSOptions: Codable, Equatable, Sendable {
    public var enable: Bool
    public var listen: String
    public var preferH3: Bool
    public var useHosts: Bool
    public var useSystemHosts: Bool
    public var respectRules: Bool
    public var ipv6: Bool
    public var enhancedMode: String // normal, fakeIp, redirHost
    public var fakeIpRange: String
    public var fakeIpFilter: [String]
    public var defaultNameserver: [String]
    public var nameserver: [String]
    public var fallback: [String]
    public var proxyServerNameserver: [String]
    public var nameserverPolicy: [String: String]
    public var fallbackFilter: FallbackFilter
}

public struct EngineOptions: Codable, Equatable, Sendable {
    public var mixedPort: UInt16
    public var socksPort: UInt16
    public var httpPort: UInt16
    public var allowLan: Bool
    public var authentication: [String]
    public var logLevel: String
    public var ipv6: Bool
    public var unifiedDelay: Bool
    public var tcpConcurrent: Bool
    public var findProcessMode: String
    public var keepAliveInterval: UInt32
    public var interfaceName: String
    public var testUrl: String
    public var userAgent: String
    public var hosts: [String: String]
    public var externalController: Bool
    public var tunStack: String
    public var tunMtu: UInt32
    public var tunStrictRoute: Bool
    public var tunExcludePo0: Bool
    public var tunRouteAddress: [String]
    public var tunDnsHijack: [String]
    public var geodataLoader: String
    public var geoAutoUpdate: Bool
    public var geoUpdateInterval: UInt32
    public var geoxUrl: GeoxURL
    public var overrideDns: Bool
    public var dns: DNSOptions
    public var addedRules: [String]
    public var bypassDomains: [String]
    public var appendSystemDns: Bool
    public var autoSetSystemDns: Bool
}

public enum HotkeyAction: String, Codable, CaseIterable, Hashable, Sendable {
    case connect
    case showWindow
    case mode
    case whitelistNow
    case systemProxy
    case tun
}

public enum HotkeyModifier: String, Codable, CaseIterable, Hashable, Sendable {
    case control
    case alt
    case shift
    case meta
}

public struct Hotkey: Codable, Equatable, Identifiable, Sendable {
    public var action: HotkeyAction
    public var key: String
    public var modifiers: [HotkeyModifier]
    public var id: String { action.rawValue }

    public init(action: HotkeyAction, key: String, modifiers: [HotkeyModifier]) {
        self.action = action
        self.key = key
        self.modifiers = modifiers
    }
}

public struct WebDav: Codable, Equatable, Sendable {
    public var url: String
    public var user: String
    public var password: String
    public var fileName: String

    public init(url: String, user: String, password: String, fileName: String) {
        self.url = url
        self.user = user
        self.password = password
        self.fileName = fileName
    }
}

public enum ThemeMode: String, Codable, CaseIterable, Identifiable, Sendable {
    case system
    case light
    case dark
    public var id: String { rawValue }
}

public struct AppSettings: Codable, Equatable, Sendable {
    public var themeMode: ThemeMode
    public var themeColor: UInt32
    public var language: String
    public var traySpeed: Bool
    public var launchAtLogin: Bool
    public var autoConnect: Bool
    public var autoCheckUpdate: Bool
    public var silentLaunch: Bool
    public var minimizeOnClose: Bool
    public var hideTimeoutNodes: Bool
    public var proxiesSort: String
    public var disclaimerAccepted: Bool
    public var developerMode: Bool
    public var hotkeys: [Hotkey]
    public var webdav: WebDav?
}

public enum Change: String, Sendable {
    case status
    case profiles
    case groups
    case whitelist
}

private struct Envelope<T: Decodable>: Decodable {
    let result: T?
    let error: String?
}

private struct OpenResult: Decodable {
    let handle: UInt64
}

private final class CallbackBox {
    let onChange: (Change) -> Void
    init(_ onChange: @escaping (Change) -> Void) { self.onChange = onChange }
}

private func cChangeBridge(_ ctx: UnsafeMutableRawPointer?, _ raw: UnsafePointer<CChar>?) {
    guard let ctx, let raw else { return }
    let box = Unmanaged<CallbackBox>.fromOpaque(ctx).takeUnretainedValue()
    let name = String(cString: raw)
    if let change = Change(rawValue: name) {
        box.onChange(change)
    }
}

public final class Po0Core: @unchecked Sendable {
    private let handle: UInt64
    private let callbackBox: Unmanaged<CallbackBox>?
    private let encoder = JSONEncoder()
    private let decoder = JSONDecoder()

    public init(options: CoreOptions, onChange: @escaping (Change) -> Void) throws {
        let data = try encoder.encode(options)
        let json = String(data: data, encoding: .utf8) ?? "{}"
        let box = Unmanaged.passRetained(CallbackBox(onChange))
        let ptr = json.withCString { cStr in
            po0_open(UnsafeMutablePointer(mutating: cStr), cChangeBridge, box.toOpaque())
        }
        guard let ptr else {
            box.release()
            throw CoreError("po0_open returned null")
        }
        defer { po0_free(ptr) }
        let respData = Data(String(cString: ptr).utf8)
        let env = try decoder.decode(Envelope<OpenResult>.self, from: respData)
        if let err = env.error {
            box.release()
            throw CoreError(err)
        }
        guard let handle = env.result?.handle else {
            box.release()
            throw CoreError("po0_open returned no handle")
        }
        self.handle = handle
        self.callbackBox = box
    }

    public func call<R: Decodable>(_ method: String) throws -> R {
        try callRaw(method, paramsJSON: "null")
    }

    public func call<P: Encodable, R: Decodable>(_ method: String, params: P) throws -> R {
        let data = try encoder.encode(params)
        let json = String(data: data, encoding: .utf8) ?? "null"
        return try callRaw(method, paramsJSON: json)
    }

    public func callVoid(_ method: String) throws {
        let _: Bool = try callRaw(method, paramsJSON: "null")
    }

    public func callVoid<P: Encodable>(_ method: String, params: P) throws {
        let data = try encoder.encode(params)
        let json = String(data: data, encoding: .utf8) ?? "null"
        let _: Bool = try callRaw(method, paramsJSON: json)
    }

    private func callRaw<R: Decodable>(_ method: String, paramsJSON: String) throws -> R {
        let ptr = method.withCString { mStr in
            paramsJSON.withCString { pStr in
                po0_call(handle, UnsafeMutablePointer(mutating: mStr), UnsafeMutablePointer(mutating: pStr))
            }
        }
        guard let ptr else { throw CoreError("po0_call returned null for \(method)") }
        defer { po0_free(ptr) }
        let respData = Data(String(cString: ptr).utf8)
        let env = try decoder.decode(Envelope<R>.self, from: respData)
        if let err = env.error {
            throw CoreError(err)
        }
        guard let result = env.result else {
            throw CoreError("empty result for \(method)")
        }
        return result
    }

    public func shutdown() {
        po0_close(handle)
    }

    deinit {
        callbackBox?.release()
    }
}
