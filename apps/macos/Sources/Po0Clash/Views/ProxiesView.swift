import AppKit
import Po0Core
import SwiftUI

struct ProxiesView: View {
    @EnvironmentObject private var model: AppModel
    @State private var selectedGroupName: String = ""
    @State private var selectedNodeID: String?
    @State private var searchText: String = ""
    @State private var showOptionsPopover = false

    private var activeGroup: ProxyGroup? {
        if let g = model.groups.first(where: { $0.name == selectedGroupName }) { return g }
        return model.groups.first(where: \.selectable) ?? model.groups.first
    }

    private var filteredNodes: [Node] {
        guard let group = activeGroup else { return [] }
        let hideTimeout = model.appSettings?.hideTimeoutNodes ?? false
        let sortMode = model.appSettings?.proxiesSort ?? "profile"
        var list = group.nodes.filter { node in
            if hideTimeout, node.delay == 0 { return false }
            if searchText.isEmpty { return true }
            return node.name.localizedCaseInsensitiveContains(searchText)
                || node.kind.localizedCaseInsensitiveContains(searchText)
        }
        switch sortMode {
        case "delay":
            list.sort {
                let a = $0.delay.map { $0 == 0 ? UInt32.max - 1 : $0 } ?? UInt32.max
                let b = $1.delay.map { $0 == 0 ? UInt32.max - 1 : $0 } ?? UInt32.max
                return a < b
            }
        case "name":
            list.sort { $0.name.localizedCompare($1.name) == .orderedAscending }
        default:
            break
        }
        return list
    }

    var body: some View {
        Group {
            if model.groups.isEmpty {
                ContentUnavailableView(
                    "暂无代理节点",
                    systemImage: "globe",
                    description: Text(model.isRunning ? "当前订阅未包含可用代理组。" : "请先在概览中开启代理服务。")
                )
            } else {
                Table(filteredNodes, selection: $selectedNodeID) {
                    TableColumn("节点名称") { node in
                        HStack(spacing: 8) {
                            Image(systemName: activeGroup?.now == node.name ? "checkmark.circle.fill" : "circle")
                                .foregroundStyle(activeGroup?.now == node.name ? Color.accentColor : Color.secondary.opacity(0.4))
                            Text(node.name)
                                .lineLimit(1)
                        }
                    }
                    TableColumn("协议") { node in
                        Text(node.kind)
                            .foregroundStyle(.secondary)
                    }
                    .width(min: 80, ideal: 110)

                    TableColumn("地区") { node in
                        Text(inferRegion(node.name))
                            .foregroundStyle(.secondary)
                    }
                    .width(min: 64, ideal: 86)

                    TableColumn("延迟") { node in
                        Text(Format.delay(node.delay))
                            .monospacedDigit()
                            .foregroundStyle(delayColor(node.delay))
                    }
                    .width(min: 64, ideal: 80)

                    TableColumn("状态") { node in
                        Text(statusLabel(node))
                            .foregroundStyle(activeGroup?.now == node.name ? .primary : .secondary)
                    }
                    .width(min: 72, ideal: 90)
                }
                .tableStyle(.inset(alternatesRowBackgrounds: true))
                .contextMenu(forSelectionType: String.self) { ids in
                    if let name = ids.first, let group = activeGroup {
                        if group.selectable {
                            Button("切换到此节点") {
                                model.selectNode(group: group.name, node: name)
                            }
                        }
                        Button("测试节点延迟") {
                            model.testSingleNode(name)
                        }
                        Divider()
                        Button("复制节点名称") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(name, forType: .string)
                        }
                    }
                } primaryAction: { ids in
                    if let name = ids.first, let group = activeGroup, group.selectable {
                        model.selectNode(group: group.name, node: name)
                    }
                }
            }
        }
        .navigationTitle("代理节点")
        .searchable(text: $searchText, placement: .toolbar, prompt: "搜索节点")
        .toolbar {
            if !model.groups.isEmpty {
                ToolbarItem(placement: .automatic) {
                    Picker("策略组", selection: Binding(
                        get: { activeGroup?.name ?? "" },
                        set: { selectedGroupName = $0 }
                    )) {
                        ForEach(model.groups) { group in
                            Text(group.name).tag(group.name)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.menu)
                }
                ToolbarItem(placement: .automatic) {
                    Button {
                        if let g = activeGroup { model.testDelay(group: g.name) }
                    } label: {
                        Image(systemName: "bolt.fill")
                    }
                    .help("一键测速")
                    .disabled(activeGroup.map { model.testingGroups.contains($0.name) } ?? true)
                }
                ToolbarItem(placement: .automatic) {
                    Button {
                        showOptionsPopover.toggle()
                    } label: {
                        Image(systemName: "slider.horizontal.3")
                    }
                    .help("视图选项")
                    .popover(isPresented: $showOptionsPopover, arrowEdge: .bottom) {
                        ProxiesOptionsPopover()
                    }
                }
            }
        }
    }

    private func statusLabel(_ node: Node) -> String {
        if activeGroup?.now == node.name { return "当前选中" }
        if node.delay == 0 { return "不可达" }
        return "可用"
    }

    private func delayColor(_ delay: UInt32?) -> Color {
        guard let delay else { return .secondary }
        if delay == 0 { return .red }
        if delay < 120 { return .green }
        if delay < 300 { return .orange }
        return .red
    }

    private func inferRegion(_ name: String) -> String {
        let map: [(String, String)] = [
            ("香港", "中国香港"), ("HK", "中国香港"),
            ("台湾", "中国台湾"), ("TW", "中国台湾"),
            ("日本", "日本"), ("JP", "日本"), ("东京", "日本"), ("大阪", "日本"),
            ("新加坡", "新加坡"), ("SG", "新加坡"),
            ("美国", "美国"), ("US", "美国"), ("硅谷", "美国"), ("洛杉矶", "美国"),
            ("英国", "英国"), ("UK", "英国"), ("伦敦", "英国"),
            ("德国", "德国"), ("DE", "德国"), ("法兰克福", "德国"),
            ("韩国", "韩国"), ("KR", "韩国"),
        ]
        for (k, v) in map where name.localizedCaseInsensitiveContains(k) {
            return v
        }
        return "—"
    }
}

private struct ProxiesOptionsPopover: View {
    @EnvironmentObject private var model: AppModel
    @State private var testURL: String = ""

    var body: some View {
        Form {
            Picker("排序方式", selection: Binding(
                get: { model.appSettings?.proxiesSort ?? "profile" },
                set: { next in
                    guard var s = model.appSettings else { return }
                    s.proxiesSort = next
                    model.saveAppSettings(s)
                }
            )) {
                Text("默认顺序").tag("profile")
                Text("按延迟").tag("delay")
                Text("按名称").tag("name")
            }

            Toggle("隐藏超时节点", isOn: Binding(
                get: { model.appSettings?.hideTimeoutNodes ?? false },
                set: { next in
                    guard var s = model.appSettings else { return }
                    s.hideTimeoutNodes = next
                    model.saveAppSettings(s)
                }
            ))

            TextField("测速地址", text: $testURL)
                .onSubmit {
                    guard var opts = model.engineOptions, !testURL.isEmpty else { return }
                    opts.testUrl = testURL
                    model.saveEngineOptions(opts)
                }
        }
        .formStyle(.grouped)
        .frame(width: 320, height: 180)
        .onAppear {
            testURL = model.engineOptions?.testUrl ?? "https://www.gstatic.com/generate_204"
        }
    }
}
