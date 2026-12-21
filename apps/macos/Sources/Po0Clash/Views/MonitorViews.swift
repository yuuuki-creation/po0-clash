import AppKit
import Po0Core
import SwiftUI

struct ConnectionsView: View {
    @EnvironmentObject private var model: AppModel
    @State private var searchText = ""
    @State private var selectedID: String?
    @State private var inspecting: Connection?
    @State private var confirmCloseAll = false

    private var filtered: [Connection] {
        if searchText.isEmpty { return model.connections.items }
        return model.connections.items.filter { c in
            c.host.localizedCaseInsensitiveContains(searchText)
                || (c.process ?? "").localizedCaseInsensitiveContains(searchText)
                || c.rule.localizedCaseInsensitiveContains(searchText)
                || c.chains.joined(separator: " ").localizedCaseInsensitiveContains(searchText)
        }
    }

    var body: some View {
        Group {
            if filtered.isEmpty {
                ContentUnavailableView(
                    "暂无活跃连接",
                    systemImage: "network",
                    description: Text(model.isRunning ? "当前没有匹配的活跃连接。" : "代理服务未运行。")
                )
            } else {
                Table(filtered, selection: $selectedID) {
                    TableColumn("目标主机") { c in
                        Text(c.host).lineLimit(1)
                    }
                    TableColumn("进程") { c in
                        Text(c.process ?? "—").foregroundStyle(.secondary).lineLimit(1)
                    }
                    .width(min: 70, ideal: 110)

                    TableColumn("命中规则") { c in
                        Text(c.rule).foregroundStyle(.secondary).lineLimit(1)
                    }
                    .width(min: 90, ideal: 130)

                    TableColumn("代理链") { c in
                        Text(c.chains.first ?? "—").foregroundStyle(.secondary).lineLimit(1)
                    }
                    .width(min: 80, ideal: 120)

                    TableColumn("流量") { c in
                        Text(Format.bytes(c.totalBytes))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                    .width(min: 70, ideal: 90)
                }
                .tableStyle(.inset(alternatesRowBackgrounds: true))
                .contextMenu(forSelectionType: String.self) { ids in
                    if let id = ids.first, let conn = filtered.first(where: { $0.id == id }) {
                        Button("查看详情…") { inspecting = conn }
                        Button("复制目标主机") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(conn.host, forType: .string)
                        }
                        Divider()
                        Button("断开此连接", role: .destructive) {
                            model.closeConnection(conn.id)
                        }
                    }
                } primaryAction: { ids in
                    if let id = ids.first, let conn = filtered.first(where: { $0.id == id }) {
                        inspecting = conn
                    }
                }
            }
        }
        .navigationTitle("活跃连接")
        .searchable(text: $searchText, placement: .toolbar, prompt: "过滤主机或进程")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Button {
                    confirmCloseAll = true
                } label: {
                    Image(systemName: "trash")
                }
                .help("断开全部连接")
                .disabled(model.connections.items.isEmpty)
            }
        }
        .sheet(item: $inspecting) { conn in
            ConnectionDetailSheet(connection: conn)
        }
        .alert("断开全部连接", isPresented: $confirmCloseAll) {
            Button("取消", role: .cancel) {}
            Button("全部断开", role: .destructive) { model.closeAllConnections() }
        } message: {
            Text("确定立即断开当前所有活跃连接吗？")
        }
        .task { await model.refreshConnections() }
    }
}

private struct ConnectionDetailSheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let connection: Connection

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section("连接详情") {
                    LabeledContent("目标主机") { Text(connection.host).textSelection(.enabled) }
                    LabeledContent("源地址") { Text(connection.source).monospacedDigit().textSelection(.enabled) }
                    LabeledContent("进程") { Text(connection.processPath ?? connection.process ?? "—").textSelection(.enabled) }
                    LabeledContent("命中规则") {
                        Text(connection.rulePayload.isEmpty ? connection.rule : "\(connection.rule) (\(connection.rulePayload))")
                    }
                    LabeledContent("代理链") { Text(connection.chains.reversed().joined(separator: " → ")) }
                    LabeledContent("累计流量") {
                        Text("↑ \(Format.bytes(connection.upload))  ↓ \(Format.bytes(connection.download))")
                            .monospacedDigit()
                    }
                }
            }
            .formStyle(.grouped)

            HStack {
                Button("断开连接", role: .destructive) {
                    model.closeConnection(connection.id)
                    dismiss()
                }
                Spacer()
                Button("关闭") { dismiss() }
                    .buttonStyle(.borderedProminent)
                    .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(width: 480, height: 390)
    }
}

struct RulesView: View {
    @EnvironmentObject private var model: AppModel
    @State private var searchText = ""
    @State private var selectedID: String?
    @State private var showMatchSheet = false

    private var filtered: [Rule] {
        if searchText.isEmpty { return model.rules }
        return model.rules.filter { r in
            r.payload.localizedCaseInsensitiveContains(searchText)
                || r.type.localizedCaseInsensitiveContains(searchText)
                || r.proxy.localizedCaseInsensitiveContains(searchText)
        }
    }

    var body: some View {
        Group {
            if filtered.isEmpty {
                ContentUnavailableView(
                    "暂无分流规则",
                    systemImage: "list.bullet",
                    description: Text(model.isRunning ? "没有匹配的规则。" : "开启代理服务后显示当前生效规则。")
                )
            } else {
                Table(filtered, selection: $selectedID) {
                    TableColumn("匹配内容") { r in
                        Text(r.payload.isEmpty ? "其余全部流量" : r.payload).lineLimit(1)
                    }
                    TableColumn("规则类型") { r in
                        Text(r.type).foregroundStyle(.secondary)
                    }
                    .width(min: 100, ideal: 140)

                    TableColumn("目标策略") { r in
                        Text(r.proxy).foregroundStyle(.secondary)
                    }
                    .width(min: 90, ideal: 130)
                }
                .tableStyle(.inset(alternatesRowBackgrounds: true))
                .contextMenu(forSelectionType: String.self) { ids in
                    if let id = ids.first, let rule = filtered.first(where: { $0.id == id }) {
                        Button("复制规则") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString("\(rule.type),\(rule.payload),\(rule.proxy)", forType: .string)
                        }
                    }
                }
            }
        }
        .navigationTitle("分流规则")
        .searchable(text: $searchText, placement: .toolbar, prompt: "搜索规则")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Button { showMatchSheet = true } label: {
                    Image(systemName: "magnifyingglass.circle")
                }
                .help("规则匹配测试")
            }
            ToolbarItem(placement: .automatic) {
                Button { Task { await model.refreshRules() } } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .help("刷新规则")
            }
        }
        .sheet(isPresented: $showMatchSheet) {
            RuleMatchSheet()
        }
        .task { await model.refreshRules() }
    }
}

private struct RuleMatchSheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var targetHost = ""
    @State private var targetPort = "443"
    @State private var result: RuleMatch?
    @State private var errorText: String?

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section("规则匹配测试") {
                    TextField("目标域名或 IP", text: $targetHost, prompt: Text("api.anthropic.com"))
                    TextField("目标端口", text: $targetPort)
                }

                if let result {
                    Section("匹配结果") {
                        LabeledContent("命中规则") {
                            Text(result.rulePayload.isEmpty ? result.ruleType : "\(result.ruleType), \(result.rulePayload)")
                        }
                        LabeledContent("最终出站") {
                            Text(result.chains.joined(separator: " → "))
                        }
                    }
                }
                if let errorText {
                    Text(errorText).foregroundStyle(.red).font(.caption)
                }
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("关闭") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("测试") {
                    Task {
                        errorText = nil
                        do {
                            result = try await model.matchRule(targetHost)
                        } catch {
                            errorText = error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(targetHost.trimmingCharacters(in: .whitespaces).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(width: 480, height: 340)
    }
}

struct LogsView: View {
    @EnvironmentObject private var model: AppModel
    @State private var levelFilter = "all"
    @State private var searchText = ""
    @State private var selectedID: String?

    private var filtered: [LogEntry] {
        model.logs.reversed().filter { entry in
            if levelFilter != "all", entry.type.lowercased() != levelFilter { return false }
            if searchText.isEmpty { return true }
            return entry.payload.localizedCaseInsensitiveContains(searchText)
        }
    }

    var body: some View {
        Group {
            if filtered.isEmpty {
                ContentUnavailableView(
                    "暂无运行日志",
                    systemImage: "terminal",
                    description: Text("内核运行时的日志会实时显示在这里。")
                )
            } else {
                Table(filtered, selection: $selectedID) {
                    TableColumn("时间") { entry in
                        Text(Format.timeOnly(entry.at))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                    .width(min: 68, ideal: 80)

                    TableColumn("级别") { entry in
                        Text(entry.type.uppercased())
                            .font(.caption)
                            .fontWeight(.medium)
                            .foregroundStyle(levelColor(entry.type))
                    }
                    .width(min: 54, ideal: 64)

                    TableColumn("日志内容") { entry in
                        Text(entry.payload)
                            .font(.system(.callout, design: .monospaced))
                            .lineLimit(1)
                    }
                }
                .tableStyle(.inset(alternatesRowBackgrounds: true))
                .contextMenu(forSelectionType: String.self) { ids in
                    if let id = ids.first, let entry = filtered.first(where: { $0.id == id }) {
                        Button("复制日志内容") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(entry.payload, forType: .string)
                        }
                    }
                }
            }
        }
        .navigationTitle("运行日志")
        .searchable(text: $searchText, placement: .toolbar, prompt: "过滤日志")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Picker("级别", selection: $levelFilter) {
                    Text("全部级别").tag("all")
                    Text("INFO").tag("info")
                    Text("WARN").tag("warning")
                    Text("ERROR").tag("error")
                    Text("DEBUG").tag("debug")
                }
                .labelsHidden()
                .pickerStyle(.menu)
            }
            ToolbarItem(placement: .automatic) {
                Button { model.clearLogs() } label: {
                    Image(systemName: "trash")
                }
                .help("清空日志")
                .disabled(model.logs.isEmpty)
            }
        }
        .task { await model.refreshLogs() }
    }

    private func levelColor(_ level: String) -> Color {
        switch level.lowercased() {
        case "error": return .red
        case "warning", "warn": return .orange
        case "debug": return .secondary
        default: return .primary
        }
    }
}
