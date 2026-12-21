import AppKit
import Po0Core
import SwiftUI

struct MenuView: View {
    @EnvironmentObject private var model: AppModel

    private var whitelistSummary: (text: String, color: Color) {
        guard let wl = model.whitelist, !wl.entries.isEmpty else {
            return ("未配置", .secondary)
        }
        if !wl.enabled { return ("已关闭", .secondary) }
        let applied = wl.entries.filter { $0.result?.outcome == "applied" }.count
        if applied == wl.entries.count { return ("全部已加白", .green) }
        if applied > 0 { return ("部分已加白 (\(applied)/\(wl.entries.count))", .orange) }
        return ("等待加白", .secondary)
    }

    var body: some View {
        VStack(spacing: 12) {
            VStack(spacing: 0) {
                HStack {
                    Text("po0-clash")
                        .font(.body)
                        .fontWeight(.medium)
                    Spacer()
                    Toggle("", isOn: Binding(
                        get: { model.isOn },
                        set: { model.setConnected($0) }
                    ))
                    .labelsHidden()
                    .toggleStyle(.switch)
                    .disabled(model.busy)
                }
                .padding(.vertical, 8)

                Divider()

                HStack {
                    Text("当前节点")
                    Spacer()
                    Text(model.status?.currentNode ?? "—")
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                .padding(.vertical, 8)

                Divider()

                MenuSpeedRow(traffic: model.menuTraffic)
                    .padding(.vertical, 8)
            }
            .padding(.horizontal, 12)
            .groupedCard()

            VStack(spacing: 0) {
                HStack {
                    Text("代理模式")
                    Spacer()
                    Picker("", selection: Binding(
                        get: { model.status?.mode ?? .rule },
                        set: { model.setMode($0) }
                    )) {
                        Text("规则").tag(Mode.rule)
                        Text("全局").tag(Mode.global)
                        Text("直连").tag(Mode.direct)
                    }
                    .labelsHidden()
                    .pickerStyle(.menu)
                    .fixedSize()
                }
                .padding(.vertical, 6)

                Divider()

                HStack {
                    Text("路由模式")
                    Spacer()
                    Picker("", selection: Binding(
                        get: { model.status?.routeMode ?? .systemProxy },
                        set: { model.setRouteMode($0) }
                    )) {
                        Text("系统代理").tag(RouteMode.systemProxy)
                        Text("虚拟网卡").tag(RouteMode.tun)
                    }
                    .labelsHidden()
                    .pickerStyle(.menu)
                    .fixedSize()
                }
                .padding(.vertical, 6)

                Divider()

                HStack {
                    Text("防火墙加白")
                    Spacer()
                    let summary = whitelistSummary
                    Text(summary.text)
                        .foregroundStyle(summary.color)
                }
                .padding(.vertical, 8)
            }
            .padding(.horizontal, 12)
            .groupedCard()

            HStack {
                Button("打开主窗口") {
                    MainWindow.shared.show()
                }
                .buttonStyle(.borderedProminent)

                Spacer()

                Button("退出") {
                    quitApp()
                }
                .buttonStyle(.bordered)
            }
        }
        .padding(14)
        .frame(width: 320)
    }
}

private struct MenuSpeedRow: View {
    @ObservedObject var traffic: MenuTraffic

    var body: some View {
        HStack {
            Text("实时速率")
            Spacer()
            HStack(spacing: 8) {
                Text("↑ \(Format.shortRate(traffic.speed?.up ?? 0))")
                Text("↓ \(Format.shortRate(traffic.speed?.down ?? 0))")
            }
            .foregroundStyle(.secondary)
            .monospacedDigit()
        }
    }
}
