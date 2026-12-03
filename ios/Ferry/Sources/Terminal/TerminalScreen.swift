import SwiftTerm
import SwiftUI

/// A session full screen: a bar with the host, the session and the link state, the terminal,
/// and buttons for keys the iPhone keyboard lacks.
struct TerminalScreen: View {
    let target: HostTarget
    let session: String
    @StateObject private var controller: TerminalController
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @AppStorage("terminalFontSize") private var fontSize = 11.0
    @State private var composing = false

    init(target: HostTarget, host: FerryHost, session: String) {
        self.target = target
        self.session = session
        let size = UserDefaults.standard.object(forKey: "terminalFontSize") as? Double ?? 11
        _controller = StateObject(wrappedValue: TerminalController(
            host: host,
            sessionName: session,
            fontSize: CGFloat(size)
        ))
    }

    var body: some View {
        VStack(spacing: 0) {
            statusBar
            TerminalHost(controller: controller)
                .background(SwiftUI.Color(Theme.terminalBackground))
            KeyBar(controller: controller, composing: $composing)
        }
        .background(SwiftUI.Color(Theme.terminalBackground).ignoresSafeArea())
        .onAppear {
            // Attach once the terminal has its size.
            DispatchQueue.main.async { controller.start() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { controller.focus() }
        }
        .onChange(of: fontSize) { _, size in
            controller.setFontSize(CGFloat(size))
        }
        .sheet(isPresented: $composing) {
            ComposeView(controller: controller)
        }
    }

    private var statusBar: some View {
        HStack(spacing: 8) {
            Button {
                controller.detach()
                dismiss()
            } label: {
                Image(systemName: "chevron.down")
                    .font(.body.weight(.semibold))
                    .frame(width: 32, height: 32)
            }
            Circle().fill(linkColor).frame(width: 8, height: 8)
            VStack(alignment: .leading, spacing: 0) {
                Text(verbatim: "\(target.name) / \(session)")
                    .font(.footnote.weight(.semibold))
                    .lineLimit(1)
                Text(linkText)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            Spacer()
            Menu {
                Button {
                    fontSize = min(fontSize + 1, 24)
                } label: {
                    Label("Larger text", systemImage: "textformat.size.larger")
                }
                Button {
                    fontSize = max(fontSize - 1, 7)
                } label: {
                    Label("Smaller text", systemImage: "textformat.size.smaller")
                }
                Button {
                    controller.focus()
                } label: {
                    Label("Fit the session to this screen", systemImage: "arrow.up.left.and.arrow.down.right")
                }
            } label: {
                Image(systemName: "ellipsis.circle")
                    .frame(width: 32, height: 32)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(barColor)
    }

    private var linkColor: SwiftUI.Color {
        switch controller.link {
        case .up: return Theme.linkUp
        case .down: return Theme.linkDown
        case .connecting: return .yellow
        case .ended: return .gray
        }
    }

    private var barColor: SwiftUI.Color {
        switch controller.link {
        case .down: return Theme.linkDown.opacity(0.35)
        case .up: return Theme.linkUp.opacity(0.12)
        case .connecting, .ended: return SwiftUI.Color.white.opacity(0.06)
        }
    }

    private var linkText: String {
        switch controller.link {
        case .connecting: return String(localized: "Connecting…")
        case .up: return controller.notice ?? String(localized: "Connected")
        case .down: return String(localized: "Connection lost, reconnecting…")
        case .ended(let message): return message
        }
    }
}

/// The SwiftTerm view, kept by the controller so that it outlives SwiftUI updates.
private struct TerminalHost: UIViewRepresentable {
    let controller: TerminalController

    func makeUIView(context: Context) -> TerminalView {
        controller.terminalView
    }

    func updateUIView(_ view: TerminalView, context: Context) {}
}

/// Keys the iPhone keyboard lacks, and the compose button. Shown below the terminal whether
/// the keyboard is up or not.
private struct KeyBar: View {
    let controller: TerminalController
    @Binding var composing: Bool

    private struct Key: Identifiable {
        let id: String
        let label: String
        let symbol: String?
        let bytes: [UInt8]
    }

    private let keys: [Key] = [
        Key(id: "esc", label: "esc", symbol: nil, bytes: [27]),
        Key(id: "ctrl-c", label: "^C", symbol: nil, bytes: [3]),
        Key(id: "tab", label: "tab", symbol: nil, bytes: [9]),
        Key(id: "up", label: "", symbol: "arrow.up", bytes: [27, 91, 65]),
        Key(id: "down", label: "", symbol: "arrow.down", bytes: [27, 91, 66]),
        Key(id: "left", label: "", symbol: "arrow.left", bytes: [27, 91, 68]),
        Key(id: "right", label: "", symbol: "arrow.right", bytes: [27, 91, 67]),
        Key(id: "enter", label: "", symbol: "return", bytes: [13]),
        Key(id: "ctrl-d", label: "^D", symbol: nil, bytes: [4]),
        Key(id: "ctrl-z", label: "^Z", symbol: nil, bytes: [26]),
        Key(id: "ctrl-r", label: "^R", symbol: nil, bytes: [18]),
        Key(id: "slash", label: "/", symbol: nil, bytes: [47]),
        Key(id: "pipe", label: "|", symbol: nil, bytes: [124]),
        Key(id: "tilde", label: "~", symbol: nil, bytes: [126]),
    ]

    var body: some View {
        HStack(spacing: 6) {
            Button {
                composing = true
            } label: {
                Image(systemName: "square.and.pencil")
                    .frame(width: 40, height: 36)
                    .background(Theme.accent.opacity(0.25), in: RoundedRectangle(cornerRadius: 6))
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(keys) { key in
                        Button {
                            UIImpactFeedbackGenerator(style: .soft).impactOccurred()
                            controller.sendKey(key.bytes)
                        } label: {
                            Group {
                                if let symbol = key.symbol {
                                    Image(systemName: symbol)
                                } else {
                                    Text(verbatim: key.label)
                                }
                            }
                            .font(.system(size: 14, weight: .medium, design: .monospaced))
                            .frame(minWidth: 36, minHeight: 36)
                            .padding(.horizontal, 2)
                            .background(SwiftUI.Color.white.opacity(0.1), in: RoundedRectangle(cornerRadius: 6))
                        }
                    }
                }
            }
            Button {
                if controller.terminalView.isFirstResponder {
                    _ = controller.terminalView.resignFirstResponder()
                } else {
                    _ = controller.terminalView.becomeFirstResponder()
                }
            } label: {
                Image(systemName: "keyboard")
                    .frame(width: 40, height: 36)
                    .background(SwiftUI.Color.white.opacity(0.1), in: RoundedRectangle(cornerRadius: 6))
            }
        }
        .foregroundStyle(.white)
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(SwiftUI.Color.white.opacity(0.05))
    }
}

/// Writing a longer message (in any input method, or by dictation) and sending it at once.
private struct ComposeView: View {
    let controller: TerminalController
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var submit = true
    @FocusState private var focused: Bool

    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: 12) {
                TextEditor(text: $text)
                    .focused($focused)
                    .font(.body)
                    .scrollContentBackground(.hidden)
                    .padding(8)
                    .background(SwiftUI.Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 10))
                Toggle("Press Return after sending", isOn: $submit)
                    .font(.footnote)
            }
            .padding()
            .navigationTitle("Message")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send") {
                        controller.sendText(text, submit: submit)
                        dismiss()
                    }
                    .disabled(text.isEmpty && !submit)
                }
            }
            .onAppear { focused = true }
        }
        .presentationDetents([.medium, .large])
    }
}
