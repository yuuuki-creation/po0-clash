import AppKit
import Po0Core
import SwiftUI
import UniformTypeIdentifiers

struct ProfilesView: View {
    @EnvironmentObject private var model: AppModel
    @State private var showAddSubscription = false
    @State private var showImportLinks = false
    @State private var editingProfile: Profile?
    @State private var overrideProfile: Profile?
    @State private var deletingProfile: Profile?

    private var otherProfiles: [Profile] {
        model.profiles.filter { $0.id != model.selectedProfile?.id }
    }

    var body: some View {
        Form {
            if let current = model.selectedProfile {
                Section("当前启用") {
                    LabeledContent(current.title) {
                        HStack(spacing: 8) {
                            if current.kind == "subscription" {
                                Button("立即更新") { model.updateProfile(current.id) }
                                    .disabled(model.busy)
                            }
                        }
                    }
                    .contextMenu { profileContextMenu(current) }

                    if let usage = current.usage, usage.total > 0 {
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(spacing: 8) {
                                Text("流量用量")
                                Text("\(Format.bytes(usage.used)) / \(Format.bytes(usage.total))")
                                    .foregroundStyle(.secondary)
                                    .monospacedDigit()
                                Spacer()
                            }
                            ProgressView(value: usage.ratio)
                                .progressViewStyle(.linear)
                        }
                        .padding(.vertical, 2)
                    }

                    LabeledContent("到期时间") {
                        Text(Format.date(current.usage?.expire))
                            .foregroundStyle(.secondary)
                            .monospacedDigit()
                    }

                    Button {
                        overrideProfile = current
                    } label: {
                        HStack {
                            Text("覆写与脚本").foregroundStyle(.primary)
                            Spacer()
                            Text("配置").foregroundStyle(.secondary)
                            Image(systemName: "chevron.right")
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }

            if !otherProfiles.isEmpty {
                Section("其他配置") {
                    ForEach(otherProfiles) { profile in
                        LabeledContent(profile.title) {
                            Button("切换启用") { model.selectProfile(profile.id) }
                                .disabled(model.busy)
                        }
                        .contextMenu { profileContextMenu(profile) }
                    }
                }
            }

            Section("导入与更新") {
                LabeledContent("从剪贴板导入分享链接") {
                    Button("粘贴导入") { showImportLinks = true }
                }

                LabeledContent("从本地文件导入 YAML") {
                    Button("选择文件") { importLocalYAML() }
                }

                if let current = model.selectedProfile, current.kind == "subscription" {
                    Picker("定时更新间隔", selection: Binding(
                        get: { current.updateHours },
                        set: { hours in
                            let edit = ProfileEdit(
                                name: current.name,
                                url: current.url,
                                autoUpdate: hours > 0,
                                updateHours: hours,
                                updateViaProxy: current.updateViaProxy ?? false
                            )
                            Task { try? await model.editProfile(current.id, edit: edit) }
                        }
                    )) {
                        Text("关闭").tag(UInt32(0))
                        Text("每 6 小时").tag(UInt32(6))
                        Text("每 12 小时").tag(UInt32(12))
                        Text("每 24 小时").tag(UInt32(24))
                    }
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle("订阅配置")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Button { showAddSubscription = true } label: {
                    Image(systemName: "plus")
                }
                .help("添加订阅链接")
            }
            ToolbarItem(placement: .automatic) {
                Button { showImportLinks = true } label: {
                    Image(systemName: "doc.on.clipboard")
                }
                .help("从分享链接导入")
            }
            ToolbarItem(placement: .automatic) {
                Button { model.updateAllProfiles() } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .help("更新全部订阅")
                .disabled(model.busy)
            }
        }
        .sheet(isPresented: $showAddSubscription) {
            AddSubscriptionSheet()
        }
        .sheet(isPresented: $showImportLinks) {
            ImportLinksSheet()
        }
        .sheet(item: $editingProfile) { profile in
            EditProfileSheet(profile: profile)
        }
        .sheet(item: $overrideProfile) { profile in
            ProfileOverrideSheet(profile: profile)
        }
        .alert("删除订阅确认", isPresented: Binding(
            get: { deletingProfile != nil },
            set: { if !$0 { deletingProfile = nil } }
        )) {
            Button("取消", role: .cancel) { deletingProfile = nil }
            Button("删除", role: .destructive) {
                if let p = deletingProfile { model.removeProfile(p.id) }
                deletingProfile = nil
            }
        } message: {
            Text("确定删除“\(deletingProfile?.title ?? "")”吗？此操作无法撤销。")
        }
    }

    @ViewBuilder
    private func profileContextMenu(_ profile: Profile) -> some View {
        if !profile.selected {
            Button("切换启用") { model.selectProfile(profile.id) }
        }
        if profile.kind == "subscription" {
            Button("立即更新") { model.updateProfile(profile.id) }
        }
        Button("编辑订阅…") { editingProfile = profile }
        Button("覆写与脚本…") { overrideProfile = profile }
        if let url = profile.url, !url.isEmpty {
            Button("复制订阅链接") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(url, forType: .string)
            }
        }
        Divider()
        Button("删除订阅", role: .destructive) { deletingProfile = profile }
    }

    private func importLocalYAML() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.yaml, .plainText]
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url,
           let content = try? String(contentsOf: url, encoding: .utf8)
        {
            let name = url.deletingPathExtension().lastPathComponent
            Task {
                do {
                    try await model.importFile(name: name, content: content)
                } catch {
                    model.notice = error.localizedDescription
                }
            }
        }
    }
}

private struct AddSubscriptionSheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var urlText = ""
    @State private var saving = false
    @State private var errorText: String?

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section("添加订阅") {
                    TextField("订阅链接", text: $urlText, prompt: Text("https://example.com/subscribe"))
                }
                if let errorText {
                    Text(errorText).foregroundStyle(.red).font(.caption)
                }
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("取消") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button(saving ? "导入中…" : "添加") {
                    saving = true
                    errorText = nil
                    Task {
                        do {
                            try await model.addSubscription(urlText)
                            dismiss()
                        } catch {
                            errorText = error.localizedDescription
                            saving = false
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(saving || urlText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(width: 480, height: 220)
    }
}

private struct EditProfileSheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let profile: Profile

    @State private var name: String
    @State private var url: String
    @State private var updateHours: UInt32
    @State private var updateViaProxy: Bool
    @State private var errorText: String?

    init(profile: Profile) {
        self.profile = profile
        _name = State(initialValue: profile.name)
        _url = State(initialValue: profile.url ?? "")
        _updateHours = State(initialValue: profile.updateHours)
        _updateViaProxy = State(initialValue: profile.updateViaProxy ?? false)
    }

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section("编辑订阅") {
                    TextField("配置名称", text: $name)
                    if profile.kind == "subscription" {
                        TextField("订阅链接", text: $url)
                        Picker("自动更新间隔", selection: $updateHours) {
                            Text("关闭").tag(UInt32(0))
                            Text("每 6 小时").tag(UInt32(6))
                            Text("每 12 小时").tag(UInt32(12))
                            Text("每 24 小时").tag(UInt32(24))
                        }
                        Toggle("仅通过代理更新", isOn: $updateViaProxy)
                    }
                }
                if let errorText {
                    Text(errorText).foregroundStyle(.red).font(.caption)
                }
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("取消") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("保存") {
                    let edit = ProfileEdit(
                        name: name,
                        url: profile.kind == "subscription" ? url : nil,
                        autoUpdate: updateHours > 0,
                        updateHours: updateHours,
                        updateViaProxy: updateViaProxy
                    )
                    Task {
                        do {
                            try await model.editProfile(profile.id, edit: edit)
                            dismiss()
                        } catch {
                            errorText = error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(width: 480, height: 320)
    }
}

private struct ImportLinksSheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var name = "自建节点合集"
    @State private var linksText = ""
    @State private var errorText: String?

    private var detectedCount: Int {
        linksText.split(separator: "\n").filter { line in
            let s = line.trimmingCharacters(in: .whitespaces)
            return s.hasPrefix("ss://") || s.hasPrefix("vmess://") || s.hasPrefix("trojan://")
                || s.hasPrefix("hysteria2://") || s.hasPrefix("hy2://") || s.hasPrefix("vless://")
        }.count
    }

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section("从分享链接导入") {
                    TextEditor(text: $linksText)
                        .font(.system(.caption, design: .monospaced))
                        .frame(height: 110)
                    TextField("本地配置名称", text: $name)
                    LabeledContent("已识别有效链接") {
                        Text("\(detectedCount) 条节点")
                            .foregroundStyle(.secondary)
                    }
                }
                if let errorText {
                    Text(errorText).foregroundStyle(.red).font(.caption)
                }
            }
            .formStyle(.grouped)

            HStack {
                Button("从剪贴板粘贴") {
                    if let clip = NSPasteboard.general.string(forType: .string) {
                        linksText = clip
                    }
                }
                Spacer()
                Button("取消") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("导入") {
                    Task {
                        do {
                            _ = try await model.importLinks(name: name, text: linksText)
                            dismiss()
                        } catch {
                            errorText = error.localizedDescription
                        }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(linksText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(width: 480, height: 340)
    }
}

private struct ProfileOverrideSheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let profile: Profile

    @State private var ov: ProfileOverride = .empty
    @State private var rulesText = ""

    var body: some View {
        VStack(spacing: 0) {
            Form {
                Section("\(profile.title) 覆写") {
                    Toggle("启用配置覆写", isOn: $ov.enabled)

                    Picker("专属覆写脚本", selection: Binding(
                        get: { ov.scriptId ?? "" },
                        set: { ov.scriptId = $0.isEmpty ? nil : $0 }
                    )) {
                        Text("未启用").tag("")
                        ForEach(model.scripts) { script in
                            Text(script.name).tag(script.id)
                        }
                    }
                }

                Section("附加直连规则") {
                    TextEditor(text: $rulesText)
                        .font(.system(.caption, design: .monospaced))
                        .frame(height: 90)
                }
            }
            .formStyle(.grouped)

            HStack {
                Spacer()
                Button("取消") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("保存") {
                    ov.addedRules = rulesText
                        .split(separator: "\n")
                        .map { $0.trimmingCharacters(in: .whitespaces) }
                        .filter { !$0.isEmpty }
                    Task {
                        try? await model.saveProfileOverride(profile.id, ov)
                        dismiss()
                    }
                }
                .buttonStyle(.borderedProminent)
                .keyboardShortcut(.defaultAction)
            }
            .padding()
        }
        .frame(width: 480, height: 340)
        .task {
            let loaded = await model.loadProfileOverride(profile.id)
            ov = loaded
            rulesText = loaded.addedRules.joined(separator: "\n")
        }
    }
}
