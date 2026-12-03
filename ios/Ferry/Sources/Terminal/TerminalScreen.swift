import PhotosUI
import SwiftTerm
import SwiftUI

/// A session full screen: a bar with the host, the session and the link state, the terminal,
/// and buttons for keys the iPhone keyboard lacks.
struct TerminalScreen: View {
    let target: HostTarget
    let session: String
    /// The name the host reports, for picking its quick commands.
    let hostname: String?
    @StateObject private var controller: TerminalController
    @EnvironmentObject private var quickCommands: QuickCommandStore
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.colorScheme) private var colorScheme
    @AppStorage("terminalFontSize") private var fontSize = 11.0
    @State private var selectingText: String?

    init(target: HostTarget, host: FerryHost, session: String, hostname: String?) {
        self.target = target
        self.session = session
        self.hostname = hostname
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
                .background(SwiftUI.Color(controller.palette.background))
                // Tapping the terminal puts the keyboard away.
                .simultaneousGesture(TapGesture().onEnded { hideKeyboard() })
            KeyRow(
                controller: controller,
                quickCommands: quickCommands.commands(for: target, hostname: hostname)
            )
            InputBar(controller: controller, target: target, hostname: hostname)
        }
        .background(SwiftUI.Color(controller.palette.background).ignoresSafeArea())
        .onChange(of: colorScheme, initial: true) { _, scheme in
            controller.applyPalette(dark: scheme == .dark)
        }
        .onAppear {
            model.noteOpened(target, session: session)
            // Attach once the terminal has its size.
            DispatchQueue.main.async { controller.start() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { controller.focus() }
        }
        .onChange(of: fontSize) { _, size in
            controller.setFontSize(CGFloat(size))
        }
        .sheet(isPresented: Binding(
            get: { selectingText != nil },
            set: { if !$0 { selectingText = nil } }
        )) {
            SelectTextView(text: selectingText ?? "")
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
                    selectingText = controller.bufferText()
                } label: {
                    Label("Select text", systemImage: "text.cursor")
                }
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
        case .connecting, .ended: return SwiftUI.Color(uiColor: .secondarySystemFill)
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
    let quickCommands: [QuickCommand]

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
        HStack(spacing: 0) {
            keys
            // Always at hand, outside the scrolling keys: puts the keyboard away.
            Button(action: hideKeyboard) {
                Image(systemName: "keyboard.chevron.compact.down")
                    .font(.system(size: 15, weight: .medium))
                    .frame(width: 44, height: 34)
                    .background(SwiftUI.Color(uiColor: .tertiarySystemFill), in: RoundedRectangle(cornerRadius: 7))
            }
            .foregroundStyle(.primary)
            .padding(.trailing, 8)
            .accessibilityLabel(Text("Hide keyboard"))
        }
        .padding(.vertical, 5)
        .background(SwiftUI.Color(uiColor: .systemBackground).opacity(0.001))
    }

    private var keys: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                if !quickCommands.isEmpty {
                    Menu {
                        ForEach(quickCommands) { row in
                            Button {
                                UIImpactFeedbackGenerator(style: .soft).impactOccurred()
                                controller.sendText(row.command, submit: true)
                            } label: {
                                Text(row.name)
                            }
                        }
                    } label: {
                        Image(systemName: "bolt.fill")
                            .font(.system(size: 14, weight: .medium))
                            .frame(minWidth: 40, minHeight: 34)
                            .background(Theme.accent.opacity(0.3), in: RoundedRectangle(cornerRadius: 7))
                    }
                }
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
                        .background(SwiftUI.Color(uiColor: .tertiarySystemFill), in: RoundedRectangle(cornerRadius: 7))
                    }
                }
            }
            .padding(.horizontal, 8)
        }
        .foregroundStyle(.primary)
    }
}

/// Puts away whatever keyboard is up.
private func hideKeyboard() {
    UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
}

/// Typing with the system keyboard: Chinese input methods, the keyboard's dictation, and a
/// hold-to-talk button. Return (Send) sends the text and presses Return in the session; on an
/// empty field it only presses Return.
private struct InputBar: View {
    let controller: TerminalController
    let target: HostTarget
    let hostname: String?
    @EnvironmentObject private var quickCommands: QuickCommandStore
    @EnvironmentObject private var model: AppModel
    @StateObject private var speech = SpeechInput()
    @State private var choosingPhotos = false
    @State private var photoItems: [PhotosPickerItem] = []
    @State private var choosingFiles = false
    @State private var takingPhoto = false
    /// Files on their way to the host.
    @State private var sending = 0
    @State private var sendError: String?
    @State private var text = ""
    /// What was typed before the current dictation take.
    @State private var beforeSpeech = ""
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 4) {
            if sending > 0 {
                Label("Sending to the host…", systemImage: "arrow.up.circle")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let error = sendError ?? speech.error {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(Theme.linkDown)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack(alignment: .bottom, spacing: 8) {
                attachMenu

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
                .background(SwiftUI.Color(uiColor: .secondarySystemFill), in: RoundedRectangle(cornerRadius: 18))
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
        .background(SwiftUI.Color(uiColor: .systemBackground).opacity(0.001))
        .onChange(of: speech.transcript) { _, heard in
            text = beforeSpeech + heard
        }
        .photosPicker(
            isPresented: $choosingPhotos,
            selection: $photoItems,
            maxSelectionCount: 10,
            matching: .any(of: [.images, .screenshots])
        )
        .onChange(of: photoItems) { _, items in
            guard !items.isEmpty else { return }
            photoItems = []
            for item in items {
                Task {
                    guard let data = try? await item.loadTransferable(type: Data.self),
                          let photo = Attachments.photoFile(data)
                    else {
                        sendError = String(localized: "This photo could not be read.")
                        return
                    }
                    await sendFile(name: "photo.\(photo.ext)", data: photo.data)
                }
            }
        }
        .fileImporter(isPresented: $choosingFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            guard case .success(let urls) = result else { return }
            for url in urls {
                let reading = url.startAccessingSecurityScopedResource()
                defer { if reading { url.stopAccessingSecurityScopedResource() } }
                guard let data = try? Data(contentsOf: url) else {
                    sendError = String(localized: "This file could not be read.")
                    continue
                }
                Task { await sendFile(name: url.lastPathComponent, data: data) }
            }
        }
        .fullScreenCover(isPresented: $takingPhoto) {
            CameraPicker { image in
                takingPhoto = false
                if let data = image?.jpegData(compressionQuality: 0.85) {
                    Task { await sendFile(name: "camera.jpg", data: data) }
                }
            }
            .ignoresSafeArea()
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
                speech.listening ? Theme.linkDown : SwiftUI.Color(uiColor: .tertiarySystemFill),
                in: Circle()
            )
            .foregroundStyle(.primary)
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

    private var attachMenu: some View {
        Menu {
            Button {
                choosingPhotos = true
            } label: {
                Label("Photos", systemImage: "photo.on.rectangle")
            }
            if UIImagePickerController.isSourceTypeAvailable(.camera) {
                Button {
                    takingPhoto = true
                } label: {
                    Label("Take photo", systemImage: "camera")
                }
            }
            Button {
                choosingFiles = true
            } label: {
                Label("Files", systemImage: "folder")
            }
            if UIPasteboard.general.hasImages {
                Button {
                    if let image = UIPasteboard.general.image,
                       let data = image.pngData()
                    {
                        Task { await sendFile(name: "pasted.png", data: data) }
                    }
                } label: {
                    Label("Paste image", systemImage: "doc.on.clipboard")
                }
            }
        } label: {
            Image(systemName: "paperclip")
                .font(.body.weight(.semibold))
                .frame(width: 38, height: 38)
                .background(SwiftUI.Color(uiColor: .tertiarySystemFill), in: Circle())
                .foregroundStyle(.primary)
        }
    }

    /// Sends a file to the host's clipboard folder (and the account's clipboard), then puts its
    /// path on the host into the field.
    private func sendFile(name original: String, data: Data) async {
        guard data.count <= Attachments.maxBytes else {
            sendError = String(localized: "Files up to 20 MB can be sent.")
            return
        }
        let name = Attachments.name(original: original)
        sendError = nil
        sending += 1
        defer { sending -= 1 }
        let host = controller.host
        do {
            let path = try await Task.detached { try host.uploadClipboard(name: name, data: data) }.value
            if !text.isEmpty && !text.hasSuffix(" ") { text += " " }
            text += path + " "
            focused = true
        } catch {
            sendError = (error as? FerryError)?.message ?? error.localizedDescription
            return
        }
        if model.accountEmail != nil {
            try? await model.supabase.uploadClipboard(name: name, data: data)
        }
    }

    private func send() {
        let expanded = quickCommands.expand(text, target: target, hostname: hostname)
        controller.sendText(expanded ?? text, submit: true)
        text = ""
        beforeSpeech = ""
    }
}
