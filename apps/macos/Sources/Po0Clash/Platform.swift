import AppKit
import Foundation
import Network
import os
import Po0Core
import Po0System
import ServiceManagement

let logger = Logger(subsystem: AppPaths.bundleID, category: "app")

enum AppPaths {
    static let bundleID = AppIdentity.bundleID

    static let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent(bundleID, isDirectory: true)
    static let data = support.appendingPathComponent("core", isDirectory: true)

    static var bundledMihomo: String? {
        Bundle.main.url(forAuxiliaryExecutable: "mihomo")?.path
    }

    static var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1.0"
    }

    static func coreOptions() throws -> CoreOptions {
        try FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        return CoreOptions(dataDir: data.path, mihomoPath: bundledMihomo, appVersion: version)
    }
}

final class NetworkWatcher {
    private let monitor = NWPathMonitor()
    private let queue = DispatchQueue(label: "io.github.yuuukicreation.po0clash.network")
    private var last: String?
    private var pending: DispatchWorkItem?

    func start(_ onChange: @escaping () -> Void) {
        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else { return }
            let signature = Self.signature(of: path)
            defer { self.last = signature }
            guard let last = self.last, last != signature else { return }
            self.pending?.cancel()
            let work = DispatchWorkItem(block: onChange)
            self.pending = work
            self.queue.asyncAfter(deadline: .now() + 1, execute: work)
        }
        monitor.start(queue: queue)
    }

    func stop() {
        monitor.cancel()
    }

    private static func signature(of path: NWPath) -> String {
        let interfaces = path.availableInterfaces.filter { $0.type != .other }.map(\.name)
        let gateways = path.gateways.map { "\($0)" }
        return "\(path.status) \(interfaces) \(gateways) \(path.supportsIPv4) \(path.supportsIPv6)"
    }
}

enum LaunchAtLogin {
    static var isEnabled: Bool { SMAppService.mainApp.status == .enabled }
    static var needsApproval: Bool { SMAppService.mainApp.status == .requiresApproval }

    static func set(_ enabled: Bool) throws {
        if enabled {
            try SMAppService.mainApp.register()
        } else {
            try SMAppService.mainApp.unregister()
        }
    }

    static func openSystemSettings() {
        SMAppService.openSystemSettingsLoginItems()
    }

    static var launchedAtLogin: Bool {
        if UserDefaults.standard.bool(forKey: "launchedAtLogin") { return true }
        guard let event = NSAppleEventManager.shared().currentAppleEvent,
              event.eventID == AEEventID(kAEOpenApplication)
        else { return false }
        return event.paramDescriptor(forKeyword: AEKeyword(keyAEPropData))?.enumCodeValue == OSType(keyAELaunchedAsLogInItem)
    }
}

enum AppLanguage {
    static func store(_ code: String?) {
        if let code, code != "system" {
            UserDefaults.standard.set([code == "zh_CN" ? "zh-Hans" : code], forKey: "AppleLanguages")
        } else {
            UserDefaults.standard.removeObject(forKey: "AppleLanguages")
        }
    }
}

@MainActor
func activateApp() {
    NSApp.activate(ignoringOtherApps: true)
}
