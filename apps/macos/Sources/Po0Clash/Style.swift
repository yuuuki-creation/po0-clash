import AppKit
import Po0Core
import SwiftUI

enum Format {
    static func bytes(_ value: UInt64) -> String {
        let (size, unit) = scaled(value)
        return String(format: unit == "B" || size >= 100 ? "%.0f %@" : "%.1f %@", size, unit)
    }

    static func rate(_ value: UInt64) -> String {
        bytes(value) + "/s"
    }

    static func shortRate(_ value: UInt64) -> String {
        let (size, unit) = scaled(value)
        let compact = unit.replacingOccurrences(of: "B", with: "")
        return String(format: size >= 100 ? "%.0f%@" : "%.1f%@", size, compact.isEmpty ? "B" : compact)
    }

    private static func scaled(_ value: UInt64) -> (size: Double, unit: String) {
        let units = ["B", "KB", "MB", "GB", "TB"]
        var size = Double(value)
        var unit = 0
        while size >= 1024, unit < units.count - 1 {
            size /= 1024
            unit += 1
        }
        return (size, units[unit])
    }

    static func delay(_ delay: UInt32?) -> String {
        guard let delay else { return "—" }
        return delay == 0 ? "超时" : "\(delay) ms"
    }

    static func date(_ unix: Int64?) -> String {
        guard let unix, unix > 0 else { return "长期有效" }
        let df = DateFormatter()
        df.dateFormat = "yyyy-MM-dd"
        return df.string(from: Date(timeIntervalSince1970: TimeInterval(unix)))
    }

    static func timeOnly(_ unix: Int64) -> String {
        let df = DateFormatter()
        df.dateFormat = "HH:mm:ss"
        return df.string(from: Date(timeIntervalSince1970: TimeInterval(unix)))
    }

    static func relativeSeconds(_ unix: Int64?) -> String {
        guard let unix, unix > 0 else { return "等待检查" }
        let diff = max(0, Int(Date().timeIntervalSince1970) - Int(unix))
        if diff < 60 { return "\(diff) 秒前已加白" }
        if diff < 3600 { return "\(diff / 60) 分钟前已加白" }
        return "\(diff / 3600) 小时前已加白"
    }
}

enum Theme {
    static let defaultColor: UInt32 = 0xFF00_7AFF

    @MainActor
    static func apply(_ settings: AppSettings?) {
        guard let settings else { return }
        switch settings.themeMode {
        case .system: NSApp.appearance = nil
        case .light: NSApp.appearance = NSAppearance(named: .aqua)
        case .dark: NSApp.appearance = NSAppearance(named: .darkAqua)
        }
    }

    static func accent(_ argb: UInt32) -> Color {
        Color(nsColor: nsAccent(argb))
    }

    static func nsAccent(_ argb: UInt32) -> NSColor {
        switch argb {
        case 0xFF00_64E0, 0xFF00_7AFF: return .systemBlue
        case 0xFF58_56D6: return .systemIndigo
        case 0xFFAF_52DE: return .systemPurple
        case 0xFFFF_2D55: return .systemPink
        case 0xFFFF_9500: return .systemOrange
        case 0xFF24_694C, 0xFF34_C759: return .systemGreen
        case 0xFF30_B0C7: return .systemTeal
        case 0xFF8E_8E93: return .systemGray
        default: return .systemBlue
        }
    }
}

struct AppTheme: ViewModifier {
    @EnvironmentObject private var model: AppModel

    func body(content: Content) -> some View {
        let accent = Theme.accent(model.appSettings?.themeColor ?? Theme.defaultColor)
        content
            .accentColor(accent)
            .tint(accent)
    }
}

extension View {
    func groupedCard() -> some View {
        padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(Color.primary.opacity(0.06), lineWidth: 0.5)
            )
    }
}
