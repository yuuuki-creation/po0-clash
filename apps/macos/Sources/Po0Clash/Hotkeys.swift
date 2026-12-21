import AppKit
import Carbon.HIToolbox
import Po0Core

@MainActor
final class Hotkeys {
    static let shared = Hotkeys()

    private(set) var failed: Set<HotkeyAction> = []
    var paused = false {
        didSet { apply(registered) }
    }

    private var registered: [Hotkey] = []
    private var refs: [EventHotKeyRef] = []
    private var actions: [UInt32: HotkeyAction] = [:]
    private var handler: EventHandlerRef?

    func register(_ hotkeys: [Hotkey]) {
        if hotkeys != registered { apply(hotkeys) }
    }

    private func apply(_ hotkeys: [Hotkey]) {
        for ref in refs { UnregisterEventHotKey(ref) }
        refs = []
        actions = [:]
        registered = hotkeys
        var failed = Set<HotkeyAction>()
        if !paused {
            installHandler()
            for (index, hotkey) in hotkeys.enumerated() {
                var ref: EventHotKeyRef?
                let id = EventHotKeyID(signature: Self.signature, id: UInt32(index))
                let status = Shortcut.keyCode(hotkey.key).map { code in
                    RegisterEventHotKey(
                        UInt32(code), Shortcut.carbonModifiers(hotkey.modifiers), id, GetEventDispatcherTarget(), 0, &ref
                    )
                }
                if status == OSStatus(noErr), let ref {
                    refs.append(ref)
                    actions[UInt32(index)] = hotkey.action
                } else {
                    failed.insert(hotkey.action)
                }
            }
        }
        self.failed = failed
    }

    private static let signature = "po0c".utf8.reduce(OSType(0)) { $0 << 8 | OSType($1) }

    private func installHandler() {
        guard handler == nil else { return }
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetEventDispatcherTarget(), hotkeyPressed, 1, &spec, nil, &handler)
    }

    fileprivate func fire(_ index: UInt32) {
        guard let action = actions[index] else { return }
        let model = AppModel.shared
        switch action {
        case .connect:
            model.setConnected(!model.isRunning)
        case .showWindow:
            MainWindow.shared.toggle()
        case .mode:
            switch model.status?.mode {
            case .rule: model.setMode(.global)
            case .global: model.setMode(.direct)
            default: model.setMode(.rule)
            }
        case .whitelistNow:
            model.whitelistNow()
        case .systemProxy:
            model.setRouteMode(.systemProxy)
        case .tun:
            model.setRouteMode(model.status?.routeMode == .tun ? .systemProxy : .tun)
        }
    }
}

private func hotkeyPressed(_: EventHandlerCallRef?, event: EventRef?, _: UnsafeMutableRawPointer?) -> OSStatus {
    var id = EventHotKeyID()
    let status = GetEventParameter(
        event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil,
        MemoryLayout<EventHotKeyID>.size, nil, &id
    )
    if status == OSStatus(noErr) {
        let index = id.id
        Task { @MainActor in Hotkeys.shared.fire(index) }
    }
    return status
}

enum Shortcut {
    private static let codes: [String: Int] = [
        "KeyA": kVK_ANSI_A, "KeyB": kVK_ANSI_B, "KeyC": kVK_ANSI_C, "KeyD": kVK_ANSI_D, "KeyE": kVK_ANSI_E,
        "KeyF": kVK_ANSI_F, "KeyG": kVK_ANSI_G, "KeyH": kVK_ANSI_H, "KeyI": kVK_ANSI_I, "KeyJ": kVK_ANSI_J,
        "KeyK": kVK_ANSI_K, "KeyL": kVK_ANSI_L, "KeyM": kVK_ANSI_M, "KeyN": kVK_ANSI_N, "KeyO": kVK_ANSI_O,
        "KeyP": kVK_ANSI_P, "KeyQ": kVK_ANSI_Q, "KeyR": kVK_ANSI_R, "KeyS": kVK_ANSI_S, "KeyT": kVK_ANSI_T,
        "KeyU": kVK_ANSI_U, "KeyV": kVK_ANSI_V, "KeyW": kVK_ANSI_W, "KeyX": kVK_ANSI_X, "KeyY": kVK_ANSI_Y,
        "KeyZ": kVK_ANSI_Z,
        "Digit0": kVK_ANSI_0, "Digit1": kVK_ANSI_1, "Digit2": kVK_ANSI_2, "Digit3": kVK_ANSI_3,
        "Digit4": kVK_ANSI_4, "Digit5": kVK_ANSI_5, "Digit6": kVK_ANSI_6, "Digit7": kVK_ANSI_7,
        "Digit8": kVK_ANSI_8, "Digit9": kVK_ANSI_9,
    ]

    static func keyCode(_ key: String) -> Int? { codes[key] }

    static func carbonModifiers(_ modifiers: [HotkeyModifier]) -> UInt32 {
        var flags = 0
        for modifier in modifiers {
            switch modifier {
            case .control: flags |= controlKey
            case .alt: flags |= optionKey
            case .shift: flags |= shiftKey
            case .meta: flags |= cmdKey
            }
        }
        return UInt32(flags)
    }

    static func display(_ hotkey: Hotkey) -> String {
        var parts: [String] = []
        if hotkey.modifiers.contains(.control) { parts.append("⌃") }
        if hotkey.modifiers.contains(.alt) { parts.append("⌥") }
        if hotkey.modifiers.contains(.shift) { parts.append("⇧") }
        if hotkey.modifiers.contains(.meta) { parts.append("⌘") }
        let keyLabel = hotkey.key.replacingOccurrences(of: "Key", with: "").replacingOccurrences(of: "Digit", with: "")
        parts.append(keyLabel)
        return parts.joined()
    }
}
