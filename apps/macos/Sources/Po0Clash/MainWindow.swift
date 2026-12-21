import AppKit
import Po0Core
import SwiftUI

@MainActor
final class MainWindow: NSObject, NSWindowDelegate {
    static let shared = MainWindow()

    private(set) var window: NSWindow?
    private static let defaultSize = NSSize(width: 960, height: 640)
    private static let minimumSize = NSSize(width: 820, height: 540)

    func show(tab: SidebarTab? = nil) {
        if let tab { AppModel.shared.selectedTab = tab }
        if window == nil { build() }
        NSApp.setActivationPolicy(.regular)
        activateApp()
        window?.makeKeyAndOrderFront(nil)
    }

    func toggle() {
        if let window, window.isVisible, NSApp.isActive {
            window.close()
        } else {
            show()
        }
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard AppModel.shared.appSettings?.minimizeOnClose == false else { return true }
        NSApp.terminate(nil)
        return false
    }

    func windowWillClose(_ notification: Notification) {
        NSApp.setActivationPolicy(.accessory)
    }

    private func build() {
        let rootView = MainRootView()
            .modifier(AppTheme())
            .environmentObject(AppModel.shared)
        let hosting = NSHostingController(rootView: rootView)
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: Self.defaultSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = "po0-clash"
        window.titleVisibility = .hidden
        window.toolbarStyle = .unified
        window.tabbingMode = .disallowed
        window.isReleasedWhenClosed = false
        window.contentMinSize = Self.minimumSize
        window.contentViewController = hosting
        window.center()
        window.setFrameAutosaveName("main-v2")
        window.delegate = self
        self.window = window
    }
}

struct MainRootView: View {
    @EnvironmentObject private var model: AppModel
    @State private var columnVisibility: NavigationSplitViewVisibility = .all

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            SidebarView(selection: $model.selectedTab)
                .navigationSplitViewColumnWidth(min: 196, ideal: 210, max: 240)
        } detail: {
            detailView
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .alert("内核异常退出", isPresented: Binding(
            get: { model.engineCrashMessage != nil },
            set: { if !$0 { model.engineCrashMessage = nil } }
        )) {
            Button("查看日志") {
                model.engineCrashMessage = nil
                model.selectedTab = .logs
            }
            Button("重启引擎") {
                model.engineCrashMessage = nil
                model.restartEngine()
            }
            Button("关闭", role: .cancel) { model.engineCrashMessage = nil }
        } message: {
            Text(model.engineCrashMessage ?? "mihomo 内核已意外终止，系统代理已自动清理。")
        }
        .alert("提示", isPresented: Binding(
            get: { model.notice != nil },
            set: { if !$0 { model.notice = nil } }
        )) {
            Button("确定", role: .cancel) { model.notice = nil }
        } message: {
            Text(model.notice ?? "")
        }
    }

    @ViewBuilder
    private var detailView: some View {
        switch model.selectedTab {
        case .overview:
            OverviewView()
        case .proxies:
            ProxiesView()
        case .profiles:
            ProfilesView()
        case .whitelist:
            WhitelistView()
        case .connections:
            ConnectionsView()
        case .rules:
            RulesView()
        case .logs:
            LogsView()
        case .settings:
            SettingsRootView()
        }
    }
}

private struct SidebarView: View {
    @EnvironmentObject private var model: AppModel
    @Binding var selection: SidebarTab

    private var proxyCount: Int {
        model.groups.first(where: \.selectable)?.nodes.count ?? 0
    }

    var body: some View {
        VStack(spacing: 0) {
            List(selection: $selection) {
                Section {
                    sidebarRow(.overview, title: "概览", icon: "house", badge: nil)
                    sidebarRow(.proxies, title: "代理", icon: "globe", badge: proxyCount > 0 ? proxyCount : nil)
                    sidebarRow(.profiles, title: "订阅", icon: "folder", badge: model.profiles.isEmpty ? nil : model.profiles.count)
                    sidebarRow(.whitelist, title: "加白", icon: "shield.lefthalf.filled", badge: model.whitelist?.entries.isEmpty == false ? model.whitelist?.entries.count : nil)
                }

                Section("监控") {
                    sidebarRow(.connections, title: "连接", icon: "network", badge: model.connections.items.isEmpty ? nil : model.connections.items.count)
                    sidebarRow(.rules, title: "规则", icon: "list.bullet", badge: nil)
                    sidebarRow(.logs, title: "日志", icon: "terminal", badge: nil)
                }

                Section("系统") {
                    sidebarRow(.settings, title: "设置", icon: "gearshape", badge: nil)
                }
            }
            .listStyle(.sidebar)

            Divider().opacity(0.4)

            SidebarFooter(traffic: model.menuTraffic, currentNode: model.status?.currentNode)
        }
    }

    private func sidebarRow(_ tab: SidebarTab, title: String, icon: String, badge: Int?) -> some View {
        HStack {
            Label(title, systemImage: icon)
            Spacer()
            if let badge {
                Text("\(badge)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            }
        }
        .tag(tab)
    }
}

private struct SidebarFooter: View {
    @ObservedObject var traffic: MenuTraffic
    let currentNode: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(currentNode ?? "未连接")
                .font(.caption)
                .fontWeight(.medium)
                .foregroundStyle(.secondary)
                .lineLimit(1)
            HStack(spacing: 8) {
                Text("↑ \(Format.rate(traffic.speed?.up ?? 0))")
                Text("↓ \(Format.rate(traffic.speed?.down ?? 0))")
            }
            .font(.caption2)
            .foregroundStyle(.tertiary)
            .monospacedDigit()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }
}
