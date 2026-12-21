import AppKit
import Foundation
import Po0Core
import Po0System

enum SidebarTab: String, CaseIterable, Identifiable {
    case overview
    case proxies
    case profiles
    case whitelist
    case connections
    case rules
    case logs
    case settings

    var id: String { rawValue }
}

@MainActor
final class MenuTraffic: ObservableObject {
    @Published var speed: Traffic?
    @Published var icon = MenuBarIcon.mark
}

@MainActor
final class AppModel: ObservableObject {
    static let shared = AppModel()

    @Published var selectedTab: SidebarTab = .overview
    @Published private(set) var status: Status?
    @Published private(set) var exitIp: ExitIP?
    @Published private(set) var appSettings: AppSettings? {
        didSet {
            Theme.apply(appSettings)
            Hotkeys.shared.register(appSettings?.hotkeys ?? [])
        }
    }
    @Published private(set) var engineOptions: EngineOptions?
    @Published private(set) var profiles: [Profile] = []
    @Published private(set) var groups: [ProxyGroup] = []
    @Published private(set) var whitelist: WhitelistState?
    @Published private(set) var connections: Connections = Connections(uploadTotal: 0, downloadTotal: 0, items: [])
    @Published private(set) var rules: [Rule] = []
    @Published private(set) var logs: [LogEntry] = []
    @Published private(set) var scripts: [Script] = []
    @Published private(set) var geoFiles: [GeoFile] = []
    @Published private(set) var licenses: [License] = []
    @Published private(set) var testingGroups: Set<String> = []
    @Published private(set) var busy = false
    @Published private(set) var launchError: String?
    @Published var notice: String?
    @Published var engineCrashMessage: String?

    let menuTraffic = MenuTraffic()
    var showsMenuBarSpeed: Bool { appSettings?.traySpeed ?? true }

    private var client: CoreClient?
    private let network = NetworkWatcher()
    private var pollTimer: Timer?
    private var lastEngineFailed = false

    var isOn: Bool { status?.engine.isOn == true }
    var isRunning: Bool { status?.engine.isRunning == true }
    var hasCore: Bool { client != nil }

    var selectedProfile: Profile? {
        profiles.first(where: \.selected) ?? profiles.first
    }

    var currentNodeDelay: UInt32? {
        guard let current = status?.currentNode else { return nil }
        for g in groups {
            if let n = g.nodes.first(where: { $0.name == current }) {
                return n.delay
            }
        }
        return nil
    }

    func launch(atLogin: Bool) {
        Task {
            do {
                let options = try await background { try AppPaths.coreOptions() }
                let client = try await CoreClient.open(options) { change in
                    Task { @MainActor in AppModel.shared.handle(change) }
                }
                self.client = client
                let check = try await client.launchStarted()
                await refreshAll()
                AppLanguage.store(appSettings?.language)
                if !atLogin, appSettings?.silentLaunch != true {
                    MainWindow.shared.show()
                }
                await adoptInstalledTunEngine()
                network.start {
                    Task { try? await client.networkChanged() }
                }
                startPolling()
                let resume = atLogin ? (try? await client.wasConnected()) == true : false
                if check.recovery == "normal", resume || appSettings?.autoConnect == true {
                    setConnected(true)
                }
                try? await client.launchFinished()
            } catch {
                launchError = error.localizedDescription
                MainWindow.shared.show()
            }
        }
    }

    func shutdown(then done: @escaping () -> Void) {
        network.stop()
        pollTimer?.invalidate()
        pollTimer = nil
        guard let client else { return done() }
        var finished = false
        let finish = {
            guard !finished else { return }
            finished = true
            done()
        }
        client.shutdown(then: finish)
        DispatchQueue.global().asyncAfter(deadline: .now() + 5) { onMainRunLoop(finish) }
    }

    private func startPolling() {
        pollTimer?.invalidate()
        pollTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
            Task { @MainActor in await self?.pollTick() }
        }
    }

    private func pollTick() async {
        guard let client else { return }
        if isRunning {
            if let t = try? await client.traffic() {
                menuTraffic.speed = t
                menuTraffic.icon = showsMenuBarSpeed ? MenuBarIcon.image(speed: t) : MenuBarIcon.mark
            }
            if selectedTab == .connections {
                if let c = try? await client.connections() { connections = c }
            }
            if selectedTab == .logs {
                if let l = try? await client.logs() { logs = l }
            }
        } else {
            menuTraffic.speed = nil
            menuTraffic.icon = MenuBarIcon.mark
        }
    }

    private func handle(_ change: Change) {
        Task {
            switch change {
            case .status:
                await refreshStatus()
                if isRunning {
                    await refreshGroups()
                    await refreshRules()
                    await refreshExitIP()
                }
            case .profiles:
                await refreshProfiles()
            case .groups:
                await refreshGroups()
            case .whitelist:
                await refreshWhitelist()
            }
        }
    }

    func refreshAll() async {
        await refreshStatus()
        await refreshSettings()
        await refreshProfiles()
        await refreshWhitelist()
        await refreshScripts()
        await refreshGeoFiles()
        await refreshLicenses()
        if isRunning {
            await refreshGroups()
            await refreshRules()
            await refreshConnections()
            await refreshLogs()
            await refreshExitIP()
        }
    }

    func refreshStatus() async {
        guard let client else { return }
        if let s = try? await client.status() {
            status = s
            if s.engine.isFailed, !lastEngineFailed {
                lastEngineFailed = true
                engineCrashMessage = s.engine.message ?? "内核异常退出"
            } else if !s.engine.isFailed {
                lastEngineFailed = false
            }
        }
    }

    func refreshSettings() async {
        guard let client else { return }
        if let s = try? await client.appSettings() { appSettings = s }
        if let o = try? await client.engineOptions() { engineOptions = o }
    }

    func refreshProfiles() async {
        guard let client else { return }
        if let p = try? await client.profiles() { profiles = p }
    }

    func refreshGroups() async {
        guard let client else { return }
        if let g = try? await client.groups() { groups = g }
    }

    func refreshWhitelist() async {
        guard let client else { return }
        if let w = try? await client.whitelist() { whitelist = w }
    }

    func refreshConnections() async {
        guard let client else { return }
        if let c = try? await client.connections() { connections = c }
    }

    func refreshRules() async {
        guard let client else { return }
        if let r = try? await client.rules() { rules = r }
    }

    func refreshLogs() async {
        guard let client else { return }
        if let l = try? await client.logs() { logs = l }
    }

    func refreshScripts() async {
        guard let client else { return }
        if let s = try? await client.scripts() { scripts = s }
    }

    func refreshGeoFiles() async {
        guard let client else { return }
        if let g = try? await client.geoFiles() { geoFiles = g }
    }

    func refreshLicenses() async {
        guard let client else { return }
        if let l = try? await client.licenses() { licenses = l }
    }

    func refreshExitIP() async {
        guard let client else { return }
        if let ip = try? await client.exitIp() { exitIp = ip }
    }

    // MARK: Engine & Routing

    func setConnected(_ on: Bool) {
        runAction { client in
            if on {
                try await self.prepareRoute(client)
                try await client.start()
            } else {
                try await client.stop()
            }
            await self.refreshStatus()
        }
    }

    func restartEngine() {
        runAction { client in
            try await client.stop()
            try await self.prepareRoute(client)
            try await client.start()
            await self.refreshStatus()
        }
    }

    func setMode(_ mode: Mode) {
        runAction { client in
            try await client.setMode(mode)
            await self.refreshStatus()
        }
    }

    func setRouteMode(_ mode: RouteMode) {
        runAction { client in
            if mode == .tun {
                guard let engine = await self.installTunEngine() else {
                    self.notice = "未获得管理员授权，继续使用系统代理。"
                    return
                }
                try await client.setMihomoPath(engine)
            } else if let bundled = AppPaths.bundledMihomo {
                try await client.setMihomoPath(bundled)
            }
            try await client.setRouteMode(mode)
            await self.refreshStatus()
        }
    }

    private func prepareRoute(_ client: CoreClient) async throws {
        guard status?.routeMode == .tun else { return }
        if let engine = await installTunEngine() {
            try await client.setMihomoPath(engine)
            return
        }
        if let bundled = AppPaths.bundledMihomo { try await client.setMihomoPath(bundled) }
        try await client.setRouteMode(.systemProxy)
        notice = "未获得管理员授权，已回退为系统代理。"
    }

    private func installTunEngine() async -> String? {
        guard let bundled = AppPaths.bundledMihomo else { return nil }
        return try? await background { TunEngine.ensureInstalled(from: bundled) }
    }

    private func adoptInstalledTunEngine() async {
        guard let client, status?.routeMode == .tun, let bundled = AppPaths.bundledMihomo else { return }
        let ready = (try? await background { TunEngine.isInstalled(matching: bundled) }) == true
        if ready { try? await client.setMihomoPath(TunEngine.installedPath) }
    }

    // MARK: Proxies

    func selectNode(group: String, node: String) {
        runAction { client in
            try await client.selectNode(group: group, node: node)
            await self.refreshGroups()
            await self.refreshStatus()
        }
    }

    func testDelay(group: String) {
        guard let client, !testingGroups.contains(group) else { return }
        let nodes = groups.first(where: { $0.name == group })?.nodes.map(\.name) ?? []
        guard !nodes.isEmpty else { return }
        testingGroups.insert(group)
        Task {
            defer { testingGroups.remove(group) }
            await withTaskGroup(of: Void.self) { tg in
                for name in nodes {
                    tg.addTask { _ = try? await client.testNodeDelay(name) }
                }
            }
            await refreshGroups()
        }
    }

    func testSingleNode(_ node: String) {
        runAction { client in
            _ = try await client.testNodeDelay(node)
            await self.refreshGroups()
        }
    }

    // MARK: Profiles

    func addSubscription(_ url: String) async throws {
        guard let client else { throw CoreError("核心未就绪") }
        _ = try await client.addSubscription(url)
        await refreshProfiles()
    }

    func importLinks(name: String, text: String) async throws -> ImportResult {
        guard let client else { throw CoreError("核心未就绪") }
        let res = try await client.importLinks(name: name, text: text)
        await refreshProfiles()
        return res
    }

    func importFile(name: String, content: String) async throws {
        guard let client else { throw CoreError("核心未就绪") }
        _ = try await client.importFile(name: name, content: content)
        await refreshProfiles()
    }

    func updateProfile(_ id: String) {
        runAction { client in
            _ = try await client.updateProfile(id)
            await self.refreshProfiles()
        }
    }

    func updateAllProfiles() {
        runAction { client in
            for p in self.profiles where p.kind == "subscription" {
                _ = try? await client.updateProfile(p.id)
            }
            await self.refreshProfiles()
        }
    }

    func selectProfile(_ id: String) {
        runAction { client in
            try await client.selectProfile(id)
            await self.refreshProfiles()
            await self.refreshStatus()
        }
    }

    func editProfile(_ id: String, edit: ProfileEdit) async throws {
        guard let client else { throw CoreError("核心未就绪") }
        _ = try await client.editProfile(id, edit)
        await refreshProfiles()
    }

    func removeProfile(_ id: String) {
        runAction { client in
            try await client.removeProfile(id)
            await self.refreshProfiles()
        }
    }

    func loadProfileOverride(_ id: String) async -> ProfileOverride {
        guard let client else { return .empty }
        return (try? await client.profileOverride(id)) ?? .empty
    }

    func saveProfileOverride(_ id: String, _ ov: ProfileOverride) async throws {
        guard let client else { throw CoreError("核心未就绪") }
        try await client.setProfileOverride(id, ov)
    }

    // MARK: Whitelist

    func whitelistNow() {
        runAction { client in
            try await client.whitelistNow()
            await self.refreshWhitelist()
        }
    }

    func addWhitelist(text: String, name: String, slot: UInt8?, intervalSecs: UInt32) async throws {
        guard let client else { throw CoreError("核心未就绪") }
        _ = try await client.addWhitelistEntries(text: text, name: name, slot: slot, intervalSecs: intervalSecs)
        await refreshWhitelist()
    }

    func updateWhitelistEntry(
        id: String, name: String, text: String?, enabled: Bool?, slot: UInt8?, clearSlot: Bool, intervalSecs: UInt32
    ) async throws {
        guard let client else { throw CoreError("核心未就绪") }
        try await client.updateWhitelistEntry(
            id: id, name: name, text: text, enabled: enabled, slot: slot, clearSlot: clearSlot, intervalSecs: intervalSecs
        )
        await refreshWhitelist()
    }

    func removeWhitelistEntry(_ id: String) {
        runAction { client in
            try await client.removeWhitelistEntry(id)
            await self.refreshWhitelist()
        }
    }

    // MARK: Connections, Rules, Logs

    func closeConnection(_ id: String) {
        runAction { client in
            try await client.closeConnection(id)
            await self.refreshConnections()
        }
    }

    func closeAllConnections() {
        runAction { client in
            try await client.closeAllConnections()
            await self.refreshConnections()
        }
    }

    func clearLogs() {
        runAction { client in
            try await client.clearLogs()
            await self.refreshLogs()
        }
    }

    func matchRule(_ input: String) async throws -> RuleMatch {
        guard let client else { throw CoreError("核心未就绪") }
        return try await client.matchRule(input)
    }

    // MARK: Settings, Scripts, Geo, Backup

    func saveAppSettings(_ settings: AppSettings) {
        appSettings = settings
        runAction { client in
            try await client.setAppSettings(settings)
        }
    }

    func saveEngineOptions(_ options: EngineOptions) {
        engineOptions = options
        runAction { client in
            try await client.setEngineOptions(options)
        }
    }

    func saveScript(_ script: Script) async throws {
        guard let client else { throw CoreError("核心未就绪") }
        _ = try await client.saveScript(script)
        await refreshScripts()
    }

    func removeScript(_ id: String) {
        runAction { client in
            try await client.removeScript(id)
            await self.refreshScripts()
        }
    }

    func updateGeo() {
        runAction { client in
            try await client.updateGeo()
            await self.refreshGeoFiles()
            self.notice = "地理数据库已更新。"
        }
    }

    func flushDnsCache() {
        runAction { client in
            try await client.flushDnsCache()
            self.notice = "DNS 缓存已刷新。"
        }
    }

    func exportBackup() async throws -> Data {
        guard let client else { throw CoreError("核心未就绪") }
        return try await client.backup()
    }

    func restoreBackup(_ data: Data, scope: String = "all") async throws {
        guard let client else { throw CoreError("核心未就绪") }
        try await client.restore(data, scope: scope)
        await refreshAll()
    }

    func checkUpdate() async throws -> Release? {
        guard let client else { throw CoreError("核心未就绪") }
        return try await client.checkUpdate()
    }

    func openLinks(_ links: [URL]) {
        for link in links {
            guard link.host == "install-config",
                  let address = URLComponents(url: link, resolvingAgainstBaseURL: false)?
                      .queryItems?.first(where: { $0.name == "url" })?.value
            else { continue }
            selectedTab = .profiles
            MainWindow.shared.show()
            Task {
                try? await addSubscription(address)
            }
        }
    }

    private func runAction(_ work: @escaping (CoreClient) async throws -> Void) {
        guard let client else { return }
        busy = true
        Task {
            defer { busy = false }
            do {
                try await work(client)
            } catch {
                notice = error.localizedDescription
            }
        }
    }
}
