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
            KeyRow(controller: controller)
            InputBar(controller: controller)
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

/// Keys the iPhone keyboard lacks, in one row above the input bar.
private struct KeyRow: View {
    let controller: TerminalController

    private struct Key: Identifiable {
        let id: String
        let label: String
        let symbol: String?
        let bytes: [UInt8]
    }

    private static let keys: [Key] = [
        Key(id: "esc", label: "esc", symbol: nil, bytes: [27]),
        Key(id: "ctrl-c", label: "^C", symbol: nil, bytes: [3]),
        Key(id: "tab", label: "tab", symbol: nil, bytes: [9]),
        // Shift-Tab, which Claude Code uses to switch modes.
        Key(id: "backtab", label: "⇧tab", symbol: nil, bytes: [27, 91, 90]),
        Key(id: "up", label: "", symbol: "arrow.up", bytes: [27, 91, 65]),
        Key(id: "down", label: "", symbol: "arrow.down", bytes: [27, 91, 66]),
        Key(id: "left", label: "", symbol: "arrow.left", bytes: [27, 91, 68]),
        Key(id: "right", label: "", symbol: "arrow.right", bytes: [27, 91, 67]),
        Key(id: "backspace", label: "", symbol: "delete.left", bytes: [127]),
        Key(id: "enter", label: "", symbol: "return", bytes: [13]),
        Key(id: "ctrl-d", label: "^D", symbol: nil, bytes: [4]),
        Key(id: "ctrl-z", label: "^Z", symbol: nil, bytes: [26]),
        Key(id: "ctrl-r", label: "^R", symbol: nil, bytes: [18]),
        Key(id: "ctrl-l", label: "^L", symbol: nil, bytes: [12]),
    ]

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(Self.keys) { key in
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
                        .frame(minWidth: 40, minHeight: 34)
                        .padding(.horizontal, 2)
                        .background(SwiftUI.Color.white.opacity(0.1), in: RoundedRectangle(cornerRadius: 7))
                    }
                }
            }
            .padding(.horizontal, 8)
        }
        .foregroundStyle(.white)
        .padding(.vertical, 5)
        .background(SwiftUI.Color.white.opacity(0.04))
    }
}

/// Typing with the system keyboard: Chinese input methods, the keyboard's dictation, and a
/// hold-to-talk button. Return (Send) sends the text and presses Return in the session; on an
/// empty field it only presses Return.
private struct InputBar: View {
    let controller: TerminalController
    @StateObject private var speech = SpeechInput()
    @State private var text = ""
    /// What was typed before the current dictation take.
    @State private var beforeSpeech = ""
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 4) {
            if let error = speech.error {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(Theme.linkDown)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack(alignment: .bottom, spacing: 8) {
                TextField(
                    speech.listening ? String(localized: "Listening…") : String(localized: "Type or hold the mic to talk"),
                    text: $text,
                    axis: .vertical
                )
                .lineLimit(1...5)
                .focused($focused)
                .submitLabel(.send)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .background(SwiftUI.Color.white.opacity(0.08), in: RoundedRectangle(cornerRadius: 18))
                .onChange(of: text) { _, value in
                    // Return on the keyboard sends (a vertical field would insert a newline).
                    if value.hasSuffix("\n") && !speech.listening {
                        text = String(value.dropLast())
                        send()
                    }
                }

                micButton

                Button(action: send) {
                    Image(systemName: text.isEmpty ? "return" : "arrow.up")
                        .font(.body.weight(.semibold))
                        .frame(width: 38, height: 38)
                        .background(Theme.accent, in: Circle())
                        .foregroundStyle(.white)
                }
            }
        }
        .padding(.horizontal, 8)
        .padding(.top, 6)
        .padding(.bottom, 6)
        .background(SwiftUI.Color.white.opacity(0.04))
        .onChange(of: speech.transcript) { _, heard in
            text = beforeSpeech + heard
        }
        #if DEBUG
        .task {
            if let path = TestHooks.environment["FERRY_TEST_SPEECH_FILE"] {
                try? await Task.sleep(for: .seconds(2))
                beforeSpeech = text
                speech.transcribe(file: URL(fileURLWithPath: path))
            }
        }
        #endif
    }

    private var micButton: some View {
        Image(systemName: speech.listening ? "waveform" : "mic.fill")
            .font(.body.weight(.semibold))
            .symbolEffect(.variableColor.iterative, isActive: speech.listening)
            .frame(width: 38, height: 38)
            .background(
                speech.listening ? Theme.linkDown : SwiftUI.Color.white.opacity(0.12),
                in: Circle()
            )
            .foregroundStyle(.white)
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { _ in
                        if !speech.listening {
                            beforeSpeech = text.isEmpty || text.hasSuffix(" ") ? text : text + " "
                            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
                            speech.start()
                        }
                    }
                    .onEnded { _ in speech.stop() }
            )
            .accessibilityLabel(Text("Hold to talk"))
    }

    private func send() {
        controller.sendText(text, submit: true)
        text = ""
        beforeSpeech = ""
    }
}
