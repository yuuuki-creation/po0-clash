import Po0Core
import SwiftUI

struct OverviewView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        Form {
            Section {
                Toggle("代理服务", isOn: Binding(
                    get: { model.isOn },
                    set: { model.setConnected($0) }
                ))
                .disabled(model.busy)

                Picker("路由模式", selection: Binding(
                    get: { model.status?.routeMode ?? .systemProxy },
                    set: { model.setRouteMode($0) }
                )) {
                    Text("系统代理").tag(RouteMode.systemProxy)
                    Text("虚拟网卡").tag(RouteMode.tun)
                }
                .pickerStyle(.menu)

                Button {
                    model.selectedTab = .proxies
                } label: {
                    HStack {
                        Text("当前节点")
                            .foregroundStyle(.primary)
                        Spacer()
                        Text(model.status?.currentNode ?? "未选择")
                            .foregroundStyle(.secondary)
                        Image(systemName: "chevron.right")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                LabeledContent("节点延迟") {
                    Text(Format.delay(model.currentNodeDelay))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }

                LabeledContent("出口地址") {
                    Text(model.exitIp?.ip ?? "—")
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }
            }

            Section("流量与订阅") {
                OverviewSpeedRow(traffic: model.menuTraffic)

                if let prof = model.selectedProfile {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 8) {
                            Text(prof.title)
                                .fontWeight(.medium)
                            if let usage = prof.usage, usage.total > 0 {
                                Text("\(Format.bytes(usage.used)) / \(Format.bytes(usage.total))")
                                    .foregroundStyle(.secondary)
                                    .monospacedDigit()
                            }
                            Spacer()
                        }
                        if let usage = prof.usage, usage.total > 0 {
                            ProgressView(value: usage.ratio)
                                .progressViewStyle(.linear)
                        }
                    }
                    .padding(.vertical, 2)
                } else {
                    LabeledContent("当前订阅") {
                        Button("添加订阅") { model.selectedTab = .profiles }
                    }
                }
            }

            Section("防火墙加白") {
                if let entries = model.whitelist?.entries, !entries.isEmpty {
                    ForEach(entries) { entry in
                        LabeledContent(entry.name) {
                            Text(whitelistStatusText(entry))
                                .foregroundStyle(entry.result?.outcome == "rejected" || entry.result?.outcome == "error" ? .red : .secondary)
                        }
                    }
                } else {
                    LabeledContent("加白账号") {
                        Button("前往配置") { model.selectedTab = .whitelist }
                    }
                }

                LabeledContent("手动检查") {
                    Button("立即加白") {
                        model.whitelistNow()
                    }
                    .disabled(model.busy)
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("概览")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Picker("代理模式", selection: Binding(
                    get: { model.status?.mode ?? .rule },
                    set: { model.setMode($0) }
                )) {
                    Text("规则模式").tag(Mode.rule)
                    Text("全局模式").tag(Mode.global)
                    Text("直连模式").tag(Mode.direct)
                }
                .labelsHidden()
                .pickerStyle(.menu)
            }
            ToolbarItem(placement: .automatic) {
                Button {
                    Task { await model.refreshAll() }
                } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .help("刷新状态")
            }
        }
    }

    private func whitelistStatusText(_ entry: WhitelistEntry) -> String {
        guard let res = entry.result else { return "等待检查" }
        switch res.outcome {
        case "applied": return Format.relativeSeconds(res.at)
        case "notApplied": return "未加白"
        case "disabled": return "已禁用"
        case "rejected": return "Token 无效"
        default: return res.message ?? "检查失败"
        }
    }
}

private struct OverviewSpeedRow: View {
    @ObservedObject var traffic: MenuTraffic

    var body: some View {
        LabeledContent("实时速率") {
            HStack(spacing: 12) {
                Text("↑ \(Format.rate(traffic.speed?.up ?? 0))")
                Text("↓ \(Format.rate(traffic.speed?.down ?? 0))")
            }
            .foregroundStyle(Color.accentColor)
            .monospacedDigit()
        }
    }
}
