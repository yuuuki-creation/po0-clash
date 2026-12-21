import Po0Core
import SwiftUI

struct WhitelistView: View {
    @EnvironmentObject private var model: AppModel
    @State private var showAddSheet = false
    @State private var editingEntry: WhitelistEntry?

    var body: some View {
        Form {
            Section {
                LabeledContent("直连物理出口") {
                    Text(model.whitelist?.directIp ?? "—")
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }

                LabeledContent("全部加白状态") {
                    Button("立即加白") {
                        model.whitelistNow()
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.busy)
                }
            }

            if let entries = model.whitelist?.entries, !entries.isEmpty {
                ForEach(entries) { entry in
                    Section {
                        Toggle("自动加白", isOn: Binding(
                            get: { entry.enabled },
                            set: { next in
                                Task {
                                    try? await model.updateWhitelistEntry(
                                        id: entry.id, name: entry.name, text: nil,
                                        enabled: next, slot: entry.slot, clearSlot: entry.slot == nil,
                                        intervalSecs: entry.intervalSecs
                                    )
                                }
                            }
                        ))

                        Button {
                            editingEntry = entry
                        } label: {
                            HStack {
                                Text("Token").foregroundStyle(.primary)
                                Spacer()
                                Text(entry.slot.map { "\(entry.label)@\($0)" } ?? entry.label)
                                    .foregroundStyle(.secondary)
                                    .monospaced()
                                Image(systemName: "chevron.right")
                                    .font(.caption)
                                    .foregroundStyle(.tertiary)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)

                        if entry.kind == "po0" {
                            Picker("固定槽位", selection: Binding<Int>(
                                get: { entry.slot.map { Int($0) } ?? -1 },
                                set: { next in
                                    Task {
                                        try? await model.updateWhitelistEntry(
                                            id: entry.id, name: entry.name, text: nil,
                                            enabled: entry.enabled,
                                            slot: next >= 0 ? UInt8(next) : nil,
                                            clearSlot: next < 0,
                                            intervalSecs: entry.intervalSecs
                                        )
                                    }
                                }
                            )) {
                                Text("自动 (FIFO)").tag(-1)
                                ForEach(0..<5, id: \.self) { slot in
                                    Text("槽位 \(slot)").tag(slot)
                                }
                            }

                            LabeledContent("检查间隔") {
                                Text("\(entry.intervalSecs) 秒")
                                    .foregroundStyle(.secondary)
                                    .monospacedDigit()
                            }
                        }
                    } header: {
                        Text(entry.name)
                    } footer: {
                        if entry.kind == "po0" {
                            Text("钉住出口不参与 FIFO 淘汰，同一 /24 网段仅保留一条记录。")
                        } else {
                            Text("ggy 固定每 11 秒自动加白，不使用槽位与自定义间隔。")
                        }
                    }
                    .contextMenu {
                        Button("立即加白") { model.whitelistNow() }
                        Button("编辑加白项…") { editingEntry = entry }
                        Divider()
                        Button("删除", role: .destructive) {
                            model.removeWhitelistEntry(entry.id)
                        }
                    }
                }
            } else {
                Section {
                    ContentUnavailableView(
                        "尚未配置加白账号",
                        systemImage: "shield.lefthalf.filled",
                        description: Text("点击右上角 + 添加 po0 或 ggy 加白 Token / 链接。")
                    )
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 20)
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("防火墙加白")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Button { showAddSheet = true } label: {
                    Image(systemName: "plus")
                }
                .help("添加加白项")
            }
            ToolbarItem(placement: .automatic) {
                Button { model.whitelistNow() } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .help("立即加白全部")
                .disabled(model.busy)
            }
        }
        .sheet(isPresented: $showAddSheet) {
            WhitelistEntrySheet(entry: nil)
        }
        .sheet(item: $editingEntry) { entry in
            WhitelistEntrySheet(entry: entry)
        }
    }
}

private struct WhitelistEntrySheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let entry: WhitelistEntry?

    @State private var kind: String
    @State private var name: String
    @State private var tokenText: String
    @State private var slotIndex: Int
    @State private var intervalText: String
    @State private var errorText: String?

    init(entry: WhitelistEntry?) {
        self.entry = entry
        _kind = State(initialValue: entry?.kind ?? "po0")
        _name = State(initialValue: entry?.name ?? "")
        _tokenText = State(initialValue: "")
        _slotIndex = State(initialValue: entry?.slot.map { Int($0) } ?? -1)
        _intervalText = State(initialValue: "\(entry?.intervalSecs ?? 30)")
    }

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section {
                    Picker("服务商", selection: $kind) {
                        Text("po0").tag("po0")
                        Text("ggy").tag("ggy")
                    }
                    .disabled(entry != nil)

                    TextField("备注名称", text: $name, prompt: Text(kind == "po0" ? "po0 主力账号" : "ggy 备用线路"))
                    TextField("Token", text: $tokenText, prompt: Text(entry == nil ? "粘贴 pgnfw_… 或完整加白链接" : "留空表示不修改"))

                    if kind == "po0" {
                        Picker("固定槽位", selection: $slotIndex) {
                            Text("自动 (FIFO)").tag(-1)
                            ForEach(0..<5, id: \.self) { s in
                                Text("槽位 \(s)").tag(s)
                            }
                        }
                        TextField("检查间隔（秒）", text: $intervalText)
                    }
                } header: {
                    Text(entry == nil ? "添加加白项" : "编辑加白项")
                } footer: {
                    Text("钉住出口不参与 FIFO 淘汰，同一 /24 网段只能出现一次。清空槽位后不再发送 slot。")
                }

                if let errorText {
                    Text(errorText).foregroundStyle(.red).font(.caption)
                }
            }
            .formStyle(.grouped)

            HStack {
                if let entry {
                    Button("删除", role: .destructive) {
                        model.removeWhitelistEntry(entry.id)
                        dismiss()
                    }
                }
                Spacer()
                Button("取消") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("保存") {
                    let slot: UInt8? = (kind == "po0" && slotIndex >= 0) ? UInt8(slotIndex) : nil
                    let interval = UInt32(intervalText) ?? 5
                    Task {
                        do {
                            if let entry {
                                try await model.updateWhitelistEntry(
                                    id: entry.id,
                                    name: name,
                                    text: tokenText.isEmpty ? nil : tokenText,
                                    enabled: entry.enabled,
                                    slot: slot,
                                    clearSlot: slot == nil,
                                    intervalSecs: interval
                                )
                            } else {
                                try await model.addWhitelist(text: tokenText, name: name, slot: slot, intervalSecs: interval)
                            }
                            dismiss()
                        } catch {
                            errorText = error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(entry == nil && tokenText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(width: 480, height: 390)
    }
}
