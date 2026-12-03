import SwiftUI

@main
struct FerryApp: App {
    @StateObject private var model = AppModel()
    @StateObject private var quickCommands = QuickCommandStore()

    var body: some Scene {
        WindowGroup {
            HostsView()
                .environmentObject(model)
                .environmentObject(quickCommands)
                .preferredColorScheme(.dark)
                .tint(Theme.accent)
        }
    }
}

enum Theme {
    /// Ferry's teal.
    static let accent = Color(red: 0.17, green: 0.70, blue: 0.66)
    static let background = Color(red: 0.05, green: 0.09, blue: 0.15)
    static let terminalBackground = UIColor(red: 0.04, green: 0.07, blue: 0.12, alpha: 1)
    static let terminalForeground = UIColor(red: 0.88, green: 0.91, blue: 0.94, alpha: 1)
    static let linkUp = Color(red: 0.30, green: 0.78, blue: 0.47)
    static let linkDown = Color(red: 0.90, green: 0.32, blue: 0.30)
}
