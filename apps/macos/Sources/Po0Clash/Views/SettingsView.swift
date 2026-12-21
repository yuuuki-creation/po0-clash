import AppKit
import Po0Core
import SwiftUI
import UniformTypeIdentifiers

enum SettingsRoute: Hashable {
    case tun
    case portAndCore
    case dnsAndOverride
    case addedRules
    case bypassDomains
    case resourcesAndScripts
    case scriptEditor(Script)
    case hotkeysAndAppearance
    case backupAndAbout
}

struct SettingsRootView: View {
    @EnvironmentObject private var model: AppModel
    @State private var path = NavigationPath()

    var body: some View {
        NavigationStack(path: $path) {
            Form {
                Section("网络与内核") {
                    NavigationLink(value: SettingsRoute.tun) {
                        LabeledContent("虚拟网卡 (TUN)") {
                            Text(model.status?.routeMode == .tun ? "已开启" : "未开启")
                                .foregroundStyle(.secondary)
                        }
                    }

                    Toggle("系统代理", isOn: Binding(
                        get: { model.status?.routeMode == .systemProxy && model.isOn },
                        set: { on in
                            if on {
                                model.setRouteMode(.systemProxy)
                                if !model.isOn { model.setConnected(true) }
                            } else if model.status?.routeMode == .systemProxy {
                                model.setConnected(false)
                            }
                        }
                    ))

                    NavigationLink(value: SettingsRoute.portAndCore) {
                        LabeledContent("代理端口与内核") {
                            Text("\(model.engineOptions?.mixedPort ?? 7894)")
                                .monospacedDigit()
                                .foregroundStyle(.secondary)
                        }
                    }

                    NavigationLink(value: SettingsRoute.dnsAndOverride) {
                        LabeledContent("DNS 与分流覆写") {
                            Text(dnsModeLabel(model.engineOptions?.dns.enhancedMode ?? "fakeIp"))
                                .foregroundStyle(.secondary)
                        }
                    }

                    NavigationLink(value: SettingsRoute.bypassDomains) {
                        LabeledContent("绕过域名与网段") {
                            Text("\(model.engineOptions?.bypassDomains.count ?? 0) 条")
                                .foregroundStyle(.secondary)
                        }
                    }
                }

                Section("资源与常规") {
                    NavigationLink(value: SettingsRoute.resourcesAndScripts) {
                        LabeledContent("资源与覆写脚本") {
                            Text("\(model.scripts.count) 个脚本")
                                .foregroundStyle(.secondary)
                        }
                    }

                    NavigationLink(value: SettingsRoute.hotkeysAndAppearance) {
                        LabeledContent("快捷键与外观") {
                            Text(themeModeLabel(model.appSettings?.themeMode ?? .system))
                                .foregroundStyle(.secondary)
                        }
                    }

                    NavigationLink(value: SettingsRoute.backupAndAbout) {
                        LabeledContent("备份、更新与关于") {
                            Text("v\(AppPaths.version)")
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle("设置")
            .navigationDestination(for: SettingsRoute.self) { route in
                switch route {
                case .tun:
                    TunSettingsView()
                case .portAndCore:
                    PortAndCoreSettingsView()
                case .dnsAndOverride:
                    DNSSettingsView(path: $path)
                case .addedRules:
                    AddedRulesSettingsView()
                case .bypassDomains:
                    BypassDomainsSettingsView()
                case .resourcesAndScripts:
                    ResourcesAndScriptsView(path: $path)
                case .scriptEditor(let script):
                    ScriptEditorView(script: script)
                case .hotkeysAndAppearance:
                    HotkeysAndAppearanceView()
                case .backupAndAbout:
                    BackupAndAboutView()
                }
            }
        }
    }

    private func dnsModeLabel(_ mode: String) -> String {
        switch mode {
        case "normal": return "普通"
        case "redirHost": return "Redir-Host"
        default: return "Fake-IP"
        }
    }

    private func themeModeLabel(_ mode: ThemeMode) -> String {
        switch mode {
        case .light: return "浅色"
        case .dark: return "深色"
        case .system: return "跟随系统"
        }
    }
}

private struct TunSettingsView: View {
    @EnvironmentObject private var model: AppModel
    @State private var mtuText = "9000"
    @State private var hijackText = "any:53"
    @State private var excludeText = ""

    var body: some View {
        Form {
            Section {
                Toggle("启用虚拟网卡", isOn: Binding(
                    get: { model.status?.routeMode == .tun },
                    set: { model.setRouteMode($0 ? .tun : .systemProxy) }
                ))

                Picker("协议栈", selection: binding(\.tunStack, default: "mixed")) {
                    Text("Mixed").tag("mixed")
                    Text("System").tag("system")
                    Text("gVisor").tag("gvisor")
                }

                TextField("MTU", text: $mtuText)
                    .onSubmit {
                        if let v = UInt32(mtuText), var o = model.engineOptions {
                            o.tunMtu = v
                            model.saveEngineOptions(o)
                        }
                    }

                Toggle("严格路由", isOn: binding(\.tunStrictRoute, default: true))

                TextField("DNS 劫持", text: $hijackText)
                    .onSubmit {
                        guard var o = model.engineOptions else { return }
                        o.tunDnsHijack = hijackText.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
                        model.saveEngineOptions(o)
                    }

                Toggle("IPv6 支持", isOn: binding(\.ipv6, default: false))
            } footer: {
                Text("首次开启虚拟网卡会请求一次管理员授权以配置 setuid root 权限。")
            }

            Section("路由排除") {
                Toggle("po0 物理出口直连排除", isOn: binding(\.tunExcludePo0, default: true))
                VStack(alignment: .leading, spacing: 6) {
                    Text("排除网段列表").font(.callout)
                    TextEditor(text: $excludeText)
                        .font(.system(.caption, design: .monospaced))
                        .frame(height: 80)
                    HStack {
                        Spacer()
                        Button("保存排除列表") {
                            guard var o = model.engineOptions else { return }
                            o.tunRouteAddress = excludeText.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
                            model.saveEngineOptions(o)
                        }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("虚拟网卡")
        .onAppear {
            if let o = model.engineOptions {
                mtuText = "\(o.tunMtu)"
                hijackText = o.tunDnsHijack.joined(separator: ", ")
                excludeText = o.tunRouteAddress.joined(separator: "\n")
            }
        }
    }

    private func binding<T>(_ keyPath: WritableKeyPath<EngineOptions, T>, default fallback: T) -> Binding<T> {
        Binding(
            get: { model.engineOptions?[keyPath: keyPath] ?? fallback },
            set: { val in
                guard var o = model.engineOptions else { return }
                o[keyPath: keyPath] = val
                model.saveEngineOptions(o)
            }
        )
    }
}

private struct PortAndCoreSettingsView: View {
    @EnvironmentObject private var model: AppModel
    @State private var portText = "7894"

    var body: some View {
        Form {
            Section("监听端口") {
                TextField("混合端口", text: $portText)
                    .onSubmit {
                        if let p = UInt16(portText), p > 0, var o = model.engineOptions {
                            o.mixedPort = p
                            model.saveEngineOptions(o)
                        }
                    }

                Toggle("允许局域网连接", isOn: Binding(
                    get: { model.engineOptions?.allowLan ?? false },
                    set: { v in
                        guard var o = model.engineOptions else { return }
                        o.allowLan = v
                        model.saveEngineOptions(o)
                    }
                ))

                Toggle("统一延迟测试", isOn: Binding(
                    get: { model.engineOptions?.unifiedDelay ?? true },
                    set: { v in
                        guard var o = model.engineOptions else { return }
                        o.unifiedDelay = v
                        model.saveEngineOptions(o)
                    }
                ))

                Toggle("TCP 并发连接", isOn: Binding(
                    get: { model.engineOptions?.tcpConcurrent ?? true },
                    set: { v in
                        guard var o = model.engineOptions else { return }
                        o.tcpConcurrent = v
                        model.saveEngineOptions(o)
                    }
                ))
            }

            Section("mihomo 引擎") {
                LabeledContent("当前版本") {
                    Text(model.status?.coreVersion ?? "未启动")
                        .foregroundStyle(.secondary)
                }
                LabeledContent("控制通道") {
                    Text(model.status?.controller ?? "Unix Socket")
                        .font(.system(.callout, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                LabeledContent("引擎操作") {
                    Button("重启引擎") { model.restartEngine() }
                        .disabled(model.busy)
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("代理端口与内核")
        .onAppear {
            portText = "\(model.engineOptions?.mixedPort ?? 7894)"
        }
    }
}

private struct DNSSettingsView: View {
    @EnvironmentObject private var model: AppModel
    @Binding var path: NavigationPath
    @State private var defaultNS = ""
    @State private var fallbackNS = ""

    var body: some View {
        Form {
            Section {
                Toggle("覆写订阅 DNS", isOn: Binding(
                    get: { model.engineOptions?.overrideDns ?? false },
                    set: { v in
                        guard var o = model.engineOptions else { return }
                        o.overrideDns = v
                        model.saveEngineOptions(o)
                    }
                ))

                Picker("增强模式", selection: Binding(
                    get: { model.engineOptions?.dns.enhancedMode ?? "fakeIp" },
                    set: { v in
                        guard var o = model.engineOptions else { return }
                        o.dns.enhancedMode = v
                        model.saveEngineOptions(o)
                    }
                )) {
                    Text("Fake-IP").tag("fakeIp")
                    Text("Redir-Host").tag("redirHost")
                    Text("普通").tag("normal")
                }

                TextField("默认 Nameserver", text: $defaultNS)
                    .onSubmit { saveDNSLists() }
                TextField("Fallback 服务器", text: $fallbackNS)
                    .onSubmit { saveDNSLists() }

                LabeledContent("DNS 缓存") {
                    Button("刷新缓存") { model.flushDnsCache() }
                        .disabled(!model.isRunning)
                }
            } header: {
                Text("DNS 配置")
            } footer: {
                Text("关闭覆写时默认沿用当前订阅自带的 DNS 配置。")
            }

            Section("附加分流规则") {
                NavigationLink(value: SettingsRoute.addedRules) {
                    LabeledContent("管理附加规则") {
                        Text("\(model.engineOptions?.addedRules.count ?? 0) 条")
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("DNS 与分流覆写")
        .onAppear {
            if let dns = model.engineOptions?.dns {
                defaultNS = dns.defaultNameserver.joined(separator: ", ")
                fallbackNS = dns.fallback.joined(separator: ", ")
            }
        }
    }

    private func saveDNSLists() {
        guard var o = model.engineOptions else { return }
        o.dns.defaultNameserver = defaultNS.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        o.dns.fallback = fallbackNS.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        model.saveEngineOptions(o)
    }
}

private struct AddedRulesSettingsView: View {
    @EnvironmentObject private var model: AppModel
    @State private var newRule = ""

    var body: some View {
        Form {
            Section {
                LabeledContent("IP-CIDR, 43.142.1.200/32") { Text("po0-direct").foregroundStyle(.secondary) }
                LabeledContent("IP-CIDR, 124.221.69.228/32") { Text("po0-direct").foregroundStyle(.secondary) }
                LabeledContent("DOMAIN-SUFFIX, guguyun.com") { Text("po0-direct").foregroundStyle(.secondary) }
            } header: {
                Text("内置直连规则")
            } footer: {
                Text("内置规则保障加白请求始终经由物理出口直连，不可删除。")
            }

            Section("自定义附加规则") {
                HStack {
                    TextField("例如：DOMAIN-SUFFIX,anthropic.com,节点选择", text: $newRule)
                    Button("添加") {
                        let trimmed = newRule.trimmingCharacters(in: .whitespacesAndNewlines)
                        guard !trimmed.isEmpty, var o = model.engineOptions else { return }
                        o.addedRules.append(trimmed)
                        model.saveEngineOptions(o)
                        newRule = ""
                    }
                    .disabled(newRule.trimmingCharacters(in: .whitespaces).isEmpty)
                }

                ForEach(model.engineOptions?.addedRules ?? [], id: \.self) { rule in
                    HStack {
                        Text(rule).font(.system(.callout, design: .monospaced))
                        Spacer()
                        Button(role: .destructive) {
                            guard var o = model.engineOptions else { return }
                            o.addedRules.removeAll { $0 == rule }
                            model.saveEngineOptions(o)
                        } label: {
                            Image(systemName: "trash")
                        }
                        .buttonStyle(.borderless)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("附加规则")
    }
}

private struct BypassDomainsSettingsView: View {
    @EnvironmentObject private var model: AppModel
    @State private var text = ""

    var body: some View {
        Form {
            Section {
                TextEditor(text: $text)
                    .font(.system(.callout, design: .monospaced))
                    .frame(minHeight: 220)
                HStack {
                    Spacer()
                    Button("保存") {
                        guard var o = model.engineOptions else { return }
                        o.bypassDomains = text.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
                        model.saveEngineOptions(o)
                    }
                    .buttonStyle(.borderedProminent)
                }
            } header: {
                Text("绕过域名与网段（每行一条）")
            }
        }
        .formStyle(.grouped)
        .navigationTitle("绕过域名与网段")
        .onAppear {
            text = (model.engineOptions?.bypassDomains ?? []).joined(separator: "\n")
        }
    }
}

private struct ResourcesAndScriptsView: View {
    @EnvironmentObject private var model: AppModel
    @Binding var path: NavigationPath

    var body: some View {
        Form {
            Section("地理数据库") {
                ForEach(model.geoFiles) { file in
                    LabeledContent(file.name) {
                        Text(file.size.map { Format.bytes($0) } ?? "未下载")
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                    }
                }
                LabeledContent("数据库更新") {
                    Button("立即更新") { model.updateGeo() }
                        .disabled(model.busy)
                }
            }

            Section("全局覆写脚本") {
                ForEach(model.scripts) { script in
                    NavigationLink(value: SettingsRoute.scriptEditor(script)) {
                        Text(script.name)
                    }
                    .contextMenu {
                        Button("删除脚本", role: .destructive) {
                            model.removeScript(script.id)
                        }
                    }
                }

                Button("新建脚本") {
                    let draft = Script(
                        name: "新建覆写脚本",
                        content: "function main(config) {\n  return config;\n}\n"
                    )
                    path.append(SettingsRoute.scriptEditor(draft))
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("资源与脚本")
        .task {
            await model.refreshGeoFiles()
            await model.refreshScripts()
        }
    }
}

private struct ScriptEditorView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var name: String
    @State private var content: String
    private let scriptID: String

    init(script: Script) {
        self.scriptID = script.id
        _name = State(initialValue: script.name)
        _content = State(initialValue: script.content)
    }

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section {
                    TextField("脚本名称", text: $name)
                }
                Section("JavaScript (UTF-8)") {
                    TextEditor(text: $content)
                        .font(.system(.callout, design: .monospaced))
                        .frame(minHeight: 280)
                }
            }
            .formStyle(.grouped)

            HStack {
                Text("JavaScript UTF-8")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Button("保存脚本") {
                    let s = Script(id: scriptID, name: name, content: content)
                    Task {
                        try? await model.saveScript(s)
                        dismiss()
                    }
                }
                .buttonStyle(.borderedProminent)
            }
            .padding()
        }
        .navigationTitle("脚本编辑器")
    }
}

private struct HotkeysAndAppearanceView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        Form {
            Section("外观与语言") {
                Picker("主题外观", selection: Binding(
                    get: { model.appSettings?.themeMode ?? .system },
                    set: { next in
                        guard var s = model.appSettings else { return }
                        s.themeMode = next
                        model.saveAppSettings(s)
                    }
                )) {
                    Text("跟随系统").tag(ThemeMode.system)
                    Text("浅色").tag(ThemeMode.light)
                    Text("深色").tag(ThemeMode.dark)
                }

                Picker("显示语言", selection: Binding(
                    get: { model.appSettings?.language ?? "system" },
                    set: { next in
                        guard var s = model.appSettings else { return }
                        s.language = next
                        AppLanguage.store(next)
                        model.saveAppSettings(s)
                    }
                )) {
                    Text("跟随系统").tag("system")
                    Text("简体中文").tag("zh-Hans")
                    Text("English").tag("en")
                }

                Toggle("菜单栏显示实时速率", isOn: Binding(
                    get: { model.appSettings?.traySpeed ?? true },
                    set: { next in
                        guard var s = model.appSettings else { return }
                        s.traySpeed = next
                        model.saveAppSettings(s)
                    }
                ))

                Toggle("登录时自动启动", isOn: Binding(
                    get: { LaunchAtLogin.isEnabled },
                    set: { next in
                        try? LaunchAtLogin.set(next)
                        guard var s = model.appSettings else { return }
                        s.launchAtLogin = next
                        model.saveAppSettings(s)
                    }
                ))
            }

            Section("全局快捷键") {
                ForEach(model.appSettings?.hotkeys ?? []) { hk in
                    LabeledContent(hotkeyTitle(hk.action)) {
                        Text(Shortcut.display(hk))
                            .font(.system(.callout, design: .monospaced))
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("快捷键与外观")
    }

    private func hotkeyTitle(_ action: HotkeyAction) -> String {
        switch action {
        case .connect: return "切换代理开关"
        case .mode: return "切换代理模式"
        case .whitelistNow: return "立即加白全部"
        case .showWindow: return "显示或隐藏主窗口"
        case .systemProxy: return "切换系统代理"
        case .tun: return "切换虚拟网卡"
        }
    }
}

private struct BackupAndAboutView: View {
    @EnvironmentObject private var model: AppModel
    @State private var showLicenses = false
    @State private var checkingUpdate = false

    var body: some View {
        Form {
            Section("备份与同步") {
                LabeledContent("导出本地备份") {
                    Button("导出 ZIP") { exportLocalBackup() }
                }
                LabeledContent("从本地文件恢复") {
                    Button("选择备份") { importLocalBackup() }
                }
            }

            Section("软件更新与信息") {
                Toggle("自动检查更新", isOn: Binding(
                    get: { model.appSettings?.autoCheckUpdate ?? true },
                    set: { next in
                        guard var s = model.appSettings else { return }
                        s.autoCheckUpdate = next
                        model.saveAppSettings(s)
                    }
                ))

                LabeledContent("当前版本") {
                    HStack(spacing: 10) {
                        Text("v\(AppPaths.version)")
                            .foregroundStyle(.secondary)
                        Button(checkingUpdate ? "检查中…" : "检查更新") {
                            checkingUpdate = true
                            Task {
                                defer { checkingUpdate = false }
                                if let rel = try? await model.checkUpdate() {
                                    model.notice = "发现新版本 \(rel.version)，请前往 GitHub Releases 下载。"
                                } else {
                                    model.notice = "当前已是最新版本。"
                                }
                            }
                        }
                        .disabled(checkingUpdate)
                    }
                }

                LabeledContent("数据与日志目录") {
                    Button("在访达中打开") {
                        NSWorkspace.shared.open(AppPaths.data)
                    }
                }

                LabeledContent("开源许可证") {
                    Button("查看") { showLicenses = true }
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("备份、更新与关于")
        .sheet(isPresented: $showLicenses) {
            VStack(spacing: 0) {
                List(model.licenses) { item in
                    LabeledContent(item.name) {
                        Text("\(item.version) (\(item.license))")
                            .foregroundStyle(.secondary)
                    }
                }
                HStack {
                    Spacer()
                    Button("关闭") { showLicenses = false }
                        .buttonStyle(.borderedProminent)
                }
                .padding()
            }
            .frame(width: 420, height: 280)
        }
    }

    private func exportLocalBackup() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.zip]
        panel.nameFieldStringValue = "po0-clash-backup.zip"
        if panel.runModal() == .OK, let url = panel.url {
            Task {
                do {
                    let data = try await model.exportBackup()
                    try data.write(to: url, options: .atomic)
                    model.notice = "备份已导出。"
                } catch {
                    model.notice = error.localizedDescription
                }
            }
        }
    }

    private func importLocalBackup() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.zip]
        if panel.runModal() == .OK, let url = panel.url, let data = try? Data(contentsOf: url) {
            Task {
                do {
                    try await model.restoreBackup(data, scope: "all")
                    model.notice = "备份已恢复。"
                } catch {
                    model.notice = error.localizedDescription
                }
            }
        }
    }
}

extension Script: Hashable {
    public func hash(into hasher: inout Hasher) {
        hasher.combine(id)
        hasher.combine(name)
    }
}
