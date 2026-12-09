import SwiftUI

@main
struct FerryApp: App {
    @StateObject private var model = AppModel()
    @StateObject private var quickCommands = QuickCommandStore()
    @AppStorage(AppearanceMode.storageKey) private var appearance = AppearanceMode.system
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            HomeView()
                .environmentObject(model)
                .environmentObject(quickCommands)
                .preferredColorScheme(appearance.colorScheme)
                .tint(Theme.accent)
                .task { quickCommands.attach(model) }
                // Quick commands changed on the account's computers come over when the app
                // comes back and when an account signs in.
                .onChange(of: scenePhase) { _, phase in
                    if phase == .active { quickCommands.sync() }
                }
                .onChange(of: model.accountEmail) { _, email in
                    if email != nil { quickCommands.sync() }
                }
        }
    }
}

/// Light, dark, or as the system is.
enum AppearanceMode: String, CaseIterable, Identifiable {
    case system, light, dark
    static let storageKey = "appearance"

    var id: String { rawValue }

    var colorScheme: ColorScheme? {
        switch self {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }

    var title: LocalizedStringKey {
        switch self {
        case .system: return "Automatic"
        case .light: return "Light"
        case .dark: return "Dark"
        }
    }
}

/// Ferry's colors. The app uses the system's colors (which follow light and dark), with Ferry's
/// teal as the accent; the terminal has a palette of its own for each.
enum Theme {
    static let accent = Color(red: 0.13, green: 0.65, blue: 0.62)
    static let linkUp = Color(red: 0.20, green: 0.70, blue: 0.40)
    static let linkDown = Color(red: 0.90, green: 0.30, blue: 0.28)

    /// The card background on the grouped background.
    static let card = Color(uiColor: .secondarySystemGroupedBackground)

    struct TerminalPalette {
        let background: UIColor
        let foreground: UIColor
        let caret: UIColor
        /// The 16 ANSI colors as 8-bit RGB.
        let ansi: [(UInt8, UInt8, UInt8)]
    }

    static let darkTerminal = TerminalPalette(
        background: UIColor(red: 0.043, green: 0.075, blue: 0.122, alpha: 1),
        foreground: UIColor(red: 0.88, green: 0.91, blue: 0.94, alpha: 1),
        caret: UIColor(red: 0.25, green: 0.82, blue: 0.78, alpha: 1),
        ansi: [
            (0x1C, 0x25, 0x33), (0xF0, 0x6C, 0x6C), (0x5F, 0xD3, 0x8D), (0xE5, 0xC0, 0x7B),
            (0x5A, 0xA9, 0xF0), (0xC6, 0x8B, 0xF0), (0x3F, 0xD1, 0xC7), (0xC8, 0xD1, 0xDC),
            (0x5C, 0x6B, 0x7F), (0xFF, 0x8A, 0x8A), (0x7E, 0xE7, 0xA8), (0xF2, 0xD4, 0x9B),
            (0x82, 0xC1, 0xFF), (0xD9, 0xAC, 0xFF), (0x6F, 0xE5, 0xDC), (0xF4, 0xF7, 0xFA),
        ]
    )

    static let lightTerminal = TerminalPalette(
        background: UIColor(red: 0.985, green: 0.985, blue: 0.975, alpha: 1),
        foreground: UIColor(red: 0.12, green: 0.16, blue: 0.21, alpha: 1),
        caret: UIColor(red: 0.08, green: 0.55, blue: 0.53, alpha: 1),
        ansi: [
            (0x24, 0x29, 0x2E), (0xCF, 0x22, 0x2E), (0x11, 0x63, 0x29), (0x7D, 0x4E, 0x00),
            (0x09, 0x69, 0xDA), (0x82, 0x50, 0xDF), (0x0A, 0x7A, 0x75), (0x6E, 0x77, 0x81),
            (0x57, 0x60, 0x6A), (0xA4, 0x0E, 0x26), (0x1A, 0x7F, 0x37), (0x63, 0x3C, 0x01),
            (0x21, 0x8B, 0xFF), (0xA4, 0x75, 0xF9), (0x0F, 0x8F, 0x88), (0x8C, 0x95, 0x9F),
        ]
    )

    static func terminal(dark: Bool) -> TerminalPalette {
        dark ? darkTerminal : lightTerminal
    }
}
