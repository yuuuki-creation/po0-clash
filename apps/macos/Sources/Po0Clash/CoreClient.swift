import Foundation
import Po0Core

private let controlQueue = DispatchQueue(label: "io.github.yuuukicreation.po0clash.control", qos: .userInitiated)
private let workQueue = DispatchQueue(label: "io.github.yuuukicreation.po0clash.work", qos: .userInitiated, attributes: .concurrent)

func background<T>(_ body: @escaping () throws -> T) async throws -> T {
    try await perform(on: workQueue, body)
}

func onMainRunLoop(_ block: @escaping () -> Void) {
    let loop = CFRunLoopGetMain()
    CFRunLoopPerformBlock(loop, CFRunLoopMode.commonModes.rawValue, block)
    CFRunLoopWakeUp(loop)
}

private func perform<T>(on queue: DispatchQueue, _ body: @escaping () throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { continuation in
        queue.async { continuation.resume(with: Result(catching: body)) }
    }
}

final class CoreClient: @unchecked Sendable {
    private let core: Po0Core

    private init(core: Po0Core) {
        self.core = core
    }

    static func open(_ options: CoreOptions, onChange: @escaping (Change) -> Void) async throws -> CoreClient {
        try await perform(on: controlQueue) {
            CoreClient(core: try Po0Core(options: options, onChange: onChange))
        }
    }

    private func control<T>(_ body: @escaping (Po0Core) throws -> T) async throws -> T {
        try await perform(on: controlQueue) { try body(self.core) }
    }

    private func work<T>(_ body: @escaping (Po0Core) throws -> T) async throws -> T {
        try await perform(on: workQueue) { try body(self.core) }
    }

    func status() async throws -> Status { try await work { try $0.call("status") } }
    func mixedProxyPort() async throws -> UInt16 { try await work { try $0.call("mixedProxyPort") } }
    func traffic() async throws -> Traffic { try await work { try $0.call("traffic") } }
    func exitIp() async throws -> ExitIP { try await work { try $0.call("exitIp") } }
    func checkUpdate() async throws -> Release? { try await work { try $0.call("checkUpdate") } }
    func wasConnected() async throws -> Bool { try await work { try $0.call("wasConnected") } }
    func launchStarted() async throws -> LaunchCheck { try await work { try $0.call("launchStarted") } }
    func launchFinished() async throws { try await work { try $0.callVoid("launchFinished") } }
    func appSettings() async throws -> AppSettings { try await work { try $0.call("appSettings") } }
    func setAppSettings(_ settings: AppSettings) async throws {
        try await work { try $0.callVoid("setAppSettings", params: settings) }
    }
    func engineOptions() async throws -> EngineOptions { try await work { try $0.call("engineOptions") } }
    func setEngineOptions(_ options: EngineOptions) async throws {
        try await control { try $0.callVoid("setEngineOptions", params: options) }
    }

    func start() async throws { try await control { try $0.callVoid("start") } }
    func stop() async throws { try await control { try $0.callVoid("stop") } }
    func setMode(_ mode: Mode) async throws {
        try await control { try $0.callVoid("setMode", params: ["mode": mode.rawValue]) }
    }
    func setRouteMode(_ mode: RouteMode) async throws {
        try await control { try $0.callVoid("setRouteMode", params: ["routeMode": mode.rawValue]) }
    }
    func setMihomoPath(_ path: String) async throws {
        try await control { try $0.callVoid("setMihomoPath", params: ["path": path]) }
    }

    func profiles() async throws -> [Profile] { try await work { try $0.call("profiles") } }
    func addSubscription(_ url: String) async throws -> Profile {
        try await work { try $0.call("addSubscription", params: ["url": url]) }
    }
    func updateProfile(_ id: String) async throws -> Profile {
        try await work { try $0.call("updateProfile", params: ["id": id]) }
    }
    func removeProfile(_ id: String) async throws {
        try await control { try $0.callVoid("removeProfile", params: ["id": id]) }
    }
    func selectProfile(_ id: String) async throws {
        try await control { try $0.callVoid("selectProfile", params: ["id": id]) }
    }
    func importLinks(name: String, text: String) async throws -> ImportResult {
        try await work { try $0.call("importLinks", params: ["name": name, "text": text]) }
    }
    func importFile(name: String, content: String) async throws -> Profile {
        try await control { try $0.call("importFile", params: ["name": name, "content": content]) }
    }
    func editProfile(_ id: String, _ edit: ProfileEdit) async throws -> Profile {
        struct Params: Encodable { let id: String; let edit: ProfileEdit }
        return try await work { try $0.call("editProfile", params: Params(id: id, edit: edit)) }
    }
    func profileOverride(_ id: String) async throws -> ProfileOverride {
        try await work { try $0.call("profileOverride", params: ["id": id]) }
    }
    func setProfileOverride(_ id: String, _ ov: ProfileOverride) async throws {
        struct Params: Encodable { let id: String; let override: ProfileOverride }
        try await control { try $0.callVoid("setProfileOverride", params: Params(id: id, override: ov)) }
    }

    func scripts() async throws -> [Script] { try await work { try $0.call("scripts") } }
    func saveScript(_ script: Script) async throws -> Script {
        try await control { try $0.call("saveScript", params: script) }
    }
    func removeScript(_ id: String) async throws {
        try await control { try $0.callVoid("removeScript", params: ["id": id]) }
    }

    func groups() async throws -> [ProxyGroup] { try await work { try $0.call("groups") } }
    func selectNode(group: String, node: String) async throws {
        try await control { try $0.callVoid("selectNode", params: ["group": group, "node": node]) }
    }
    func testNodeDelay(_ node: String) async throws -> UInt32 {
        try await work { try $0.call("testNodeDelay", params: ["node": node]) }
    }

    func connections() async throws -> Connections { try await work { try $0.call("connections") } }
    func closeConnection(_ id: String) async throws {
        try await work { try $0.callVoid("closeConnection", params: ["id": id]) }
    }
    func closeAllConnections() async throws { try await work { try $0.callVoid("closeAllConnections") } }

    func logs() async throws -> [LogEntry] { try await work { try $0.call("logs") } }
    func clearLogs() async throws { try await work { try $0.callVoid("clearLogs") } }

    func rules() async throws -> [Rule] { try await work { try $0.call("rules") } }
    func matchRule(_ input: String) async throws -> RuleMatch {
        try await work { try $0.call("matchRule", params: ["input": input]) }
    }

    func geoFiles() async throws -> [GeoFile] { try await work { try $0.call("geoFiles") } }
    func updateGeo() async throws { try await work { try $0.callVoid("updateGeo") } }
    func flushDnsCache() async throws { try await work { try $0.callVoid("flushDnsCache") } }

    func whitelist() async throws -> WhitelistState { try await work { try $0.call("whitelist") } }
    func setWhitelistEnabled(_ enabled: Bool) async throws {
        try await control { try $0.callVoid("setWhitelistEnabled", params: ["enabled": enabled]) }
    }
    func addWhitelistEntries(text: String, name: String, slot: UInt8?, intervalSecs: UInt32) async throws -> [WhitelistEntry] {
        struct Params: Encodable { let text: String; let name: String; let slot: UInt8?; let intervalSecs: UInt32 }
        return try await work { try $0.call("addWhitelistEntries", params: Params(text: text, name: name, slot: slot, intervalSecs: intervalSecs)) }
    }
    func updateWhitelistEntry(
        id: String, name: String, text: String?, enabled: Bool?, slot: UInt8?, clearSlot: Bool, intervalSecs: UInt32
    ) async throws {
        struct Params: Encodable {
            let id: String; let name: String; let text: String?; let enabled: Bool?
            let slot: UInt8?; let clearSlot: Bool; let intervalSecs: UInt32
        }
        try await control {
            try $0.callVoid(
                "updateWhitelistEntry",
                params: Params(id: id, name: name, text: text, enabled: enabled, slot: slot, clearSlot: clearSlot, intervalSecs: intervalSecs)
            )
        }
    }
    func removeWhitelistEntry(_ id: String) async throws {
        try await control { try $0.callVoid("removeWhitelistEntry", params: ["id": id]) }
    }
    func whitelistNow() async throws { try await work { try $0.callVoid("whitelistNow") } }
    func networkChanged() async throws { try await work { try $0.callVoid("networkChanged") } }

    func backup() async throws -> Data {
        let b64: String = try await work { try $0.call("backup") }
        guard let data = Data(base64Encoded: b64) else { throw CoreError("invalid backup data") }
        return data
    }
    func restore(_ data: Data, scope: String) async throws {
        try await control { try $0.callVoid("restore", params: ["dataBase64": data.base64EncodedString(), "scope": scope]) }
    }
    func checkWebDav(_ dav: WebDav) async throws { try await work { try $0.callVoid("checkWebdav", params: dav) } }
    func backupToWebDav() async throws { try await work { try $0.callVoid("backupToWebdav") } }
    func restoreFromWebDav(scope: String) async throws {
        try await control { try $0.callVoid("restoreFromWebdav", params: ["scope": scope]) }
    }
    func licenses() async throws -> [License] { try await work { try $0.call("licenses") } }

    func shutdown(then done: @escaping () -> Void) {
        controlQueue.async {
            self.core.shutdown()
            onMainRunLoop(done)
        }
    }
}
