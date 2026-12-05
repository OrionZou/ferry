import SwiftTerm
import SwiftUI
import UIKit

/// A session someone shares, opened from its link: its terminal, and with edit access the keys
/// and the input bar.
@MainActor
final class ViewerController: NSObject, ObservableObject, TerminalViewDelegate, KeySink {
    enum Link: Equatable {
        case joining
        case up
        case down
        case ended(String)
    }

    @Published private(set) var link = Link.joining
    @Published private(set) var sharer = ""
    @Published private(set) var role = ShareRole.reader
    @Published private(set) var running = false
    @Published private(set) var pendingLine = ""
    @Published private(set) var viewers: [String] = []
    @Published var notice: String?
    @Published private(set) var palette = Theme.darkTerminal
    @Published private(set) var editRequested = false

    let terminalView: TerminalView
    let sessionID: String
    private var view: SharedSessionView?
    private var events: ViewerEvents?
    /// The sharer's terminal width, which the font is fitted to.
    private var sharerCols = 80
    private var width: CGFloat = 390

    init(sessionID: String) {
        self.sessionID = sessionID
        terminalView = TerminalView(frame: CGRect(x: 0, y: 0, width: 390, height: 600))
        super.init()
        terminalView.terminalDelegate = self
        terminalView.inputView = UIView(frame: .zero)
        terminalView.inputAccessoryView = nil
        applyPalette(dark: true)
        terminalView.font = UIFont.monospacedSystemFont(ofSize: 11, weight: .regular)
    }

    func applyPalette(dark: Bool) {
        let palette = Theme.terminal(dark: dark)
        self.palette = palette
        terminalView.nativeBackgroundColor = palette.background
        terminalView.nativeForegroundColor = palette.foreground
        terminalView.caretColor = palette.caret
        terminalView.installColors(palette.ansi.map { red, green, blue in
            SwiftTerm.Color(red: UInt16(red) * 257, green: UInt16(green) * 257, blue: UInt16(blue) * 257)
        })
    }

    func start(model: AppModel) {
        guard view == nil else { return }
        Task {
            do {
                let account = try await model.supabase.shareAccount()
                let events = ViewerEvents(controller: self)
                self.events = events
                view = watchSharedSession(
                    account: account,
                    link: model.accountLink,
                    sessionId: sessionID,
                    listener: events
                )
            } catch {
                link = .ended(String(localized: "Sign in to watch shared sessions."))
            }
        }
    }

    func leave() {
        view?.leave()
    }

    func requestEdit() {
        editRequested = true
        view?.requestEdit()
    }

    /// The width the terminal has on screen.
    func setWidth(_ width: CGFloat) {
        guard width > 0, abs(width - self.width) > 0.5 else { return }
        self.width = width
        fitFont()
    }

    /// Picks the font size at which the sharer's lines fit the screen's width.
    private func fitFont() {
        let probe = UIFont.monospacedSystemFont(ofSize: 10, weight: .regular)
        let charWidth = ("W" as NSString).size(withAttributes: [.font: probe]).width / 10
        let size = (width - 6) / (CGFloat(max(sharerCols, 20)) * charWidth)
        let clamped = min(max(size.rounded(.down), 5), 14)
        if terminalView.font.pointSize != clamped {
            terminalView.font = UIFont.monospacedSystemFont(ofSize: clamped, weight: .regular)
        }
    }

    func bufferText() -> String {
        String(decoding: terminalView.getBufferAsData(), as: UTF8.self)
    }

    // MARK: KeySink

    nonisolated func sendKey(_ bytes: [UInt8]) {
        MainActor.assumeIsolated {
            view?.sendInput(data: Data(bytes))
        }
    }

    func sendText(_ text: String, submit: Bool) {
        var bytes = Array(text.replacingOccurrences(of: "\n", with: "\r").utf8)
        if submit { bytes.append(13) }
        view?.sendInput(data: Data(bytes))
    }

    // MARK: Called by `ViewerEvents`

    fileprivate func joined(sharer: String, role: ShareRole, cols: UInt16) {
        self.sharer = sharer
        self.role = role
        sharerCols = Int(cols)
        fitFont()
        link = .up
    }

    fileprivate func output(_ data: Data) {
        terminalView.feed(byteArray: ArraySlice([UInt8](data)))
    }

    fileprivate func size(cols: UInt16) {
        sharerCols = Int(cols)
        fitFont()
    }

    fileprivate func changed(role: ShareRole) {
        self.role = role
        if role == .editor { editRequested = false }
    }

    fileprivate func changed(running: Bool) { self.running = running }
    fileprivate func changed(pendingLine: String) { self.pendingLine = pendingLine }
    fileprivate func changed(viewers: [String]) { self.viewers = viewers }

    fileprivate func changed(up: Bool) {
        if case .ended = link { return }
        link = up ? .up : .down
    }

    fileprivate func ended(_ reason: String) {
        link = .ended(reason.isEmpty ? String(localized: "You left the shared session.") : coreText(reason))
        view = nil
        events = nil
    }

    // MARK: TerminalViewDelegate

    nonisolated func send(source: TerminalView, data: ArraySlice<UInt8>) {
        sendKey(Array(data))
    }

    nonisolated func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {}
    nonisolated func setTerminalTitle(source: TerminalView, title: String) {}
    nonisolated func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
    nonisolated func scrolled(source: TerminalView, position: Double) {}
    nonisolated func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
        if let url = URL(string: link), url.scheme == "http" || url.scheme == "https" {
            DispatchQueue.main.async { UIApplication.shared.open(url) }
        }
    }
    nonisolated func bell(source: TerminalView) {}
    nonisolated func clipboardCopy(source: TerminalView, content: Data) {
        if let text = String(data: content, encoding: .utf8) {
            DispatchQueue.main.async { UIPasteboard.general.string = text }
        }
    }
    nonisolated func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}
    nonisolated func notification(source: TerminalView, title: String, body: String) {}
}

/// The core's callbacks for a watched session, passed on to the controller on the main thread.
private final class ViewerEvents: ViewerListener, @unchecked Sendable {
    weak var controller: ViewerController?
    private var pending = Data()
    private var flushScheduled = false
    private let lock = NSLock()

    init(controller: ViewerController) {
        self.controller = controller
    }

    private func onMain(_ work: @escaping @MainActor (ViewerController) -> Void) {
        DispatchQueue.main.async { [weak self] in
            guard let controller = self?.controller else { return }
            MainActor.assumeIsolated { work(controller) }
        }
    }

    func onJoined(sharer: String, role: ShareRole, cols: UInt16, rows: UInt16) {
        onMain { $0.joined(sharer: sharer, role: role, cols: cols) }
    }

    func onOutput(data: Data) {
        // Output is put together and fed once per turn of the main thread.
        lock.lock()
        pending.append(data)
        let schedule = !flushScheduled
        flushScheduled = true
        lock.unlock()
        if schedule {
            onMain { [weak self] controller in
                guard let self else { return }
                self.lock.lock()
                let bytes = self.pending
                self.pending = Data()
                self.flushScheduled = false
                self.lock.unlock()
                controller.output(bytes)
            }
        }
    }

    func onSize(cols: UInt16, rows: UInt16) { onMain { $0.size(cols: cols) } }
    func onRole(role: ShareRole) { onMain { $0.changed(role: role) } }
    func onRunning(running: Bool) { onMain { $0.changed(running: running) } }
    func onPendingLine(line: String) { onMain { $0.changed(pendingLine: line) } }
    func onViewers(names: [String]) { onMain { $0.changed(viewers: names) } }
    func onLink(up: Bool) { onMain { $0.changed(up: up) } }
    func onNotice(message: String) { onMain { $0.notice = coreText(message) } }
    func onEnded(reason: String) { onMain { $0.ended(reason) } }
}

/// A shared session full screen.
struct SharedSessionScreen: View {
    @StateObject private var controller: ViewerController
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var colorScheme
    @State private var selectingText: String?
    @State private var text = ""

    init(sessionID: String) {
        _controller = StateObject(wrappedValue: ViewerController(sessionID: sessionID))
    }

    var body: some View {
        VStack(spacing: 0) {
            statusBar
            GeometryReader { geometry in
                ViewerTerminalHost(controller: controller)
                    .onAppear { controller.setWidth(geometry.size.width) }
                    .onChange(of: geometry.size.width) { _, width in controller.setWidth(width) }
            }
            .background(SwiftUI.Color(controller.palette.background))
            .simultaneousGesture(TapGesture().onEnded { hideKeyboard() })
            bottom
        }
        .background(SwiftUI.Color(controller.palette.background).ignoresSafeArea())
        .onChange(of: colorScheme, initial: true) { _, scheme in
            controller.applyPalette(dark: scheme == .dark)
        }
        .onAppear { controller.start(model: model) }
        .alert(
            "Shared session",
            isPresented: Binding(
                get: { controller.notice != nil },
                set: { if !$0 { controller.notice = nil } }
            )
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(controller.notice ?? "")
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
                controller.leave()
                dismiss()
            } label: {
                Image(systemName: "chevron.down")
                    .font(.body.weight(.semibold))
                    .frame(width: 32, height: 32)
            }
            Circle().fill(linkColor).frame(width: 8, height: 8)
            VStack(alignment: .leading, spacing: 0) {
                Text(title)
                    .font(.footnote.weight(.semibold))
                    .lineLimit(1)
                Text(subtitle)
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
                    UIPasteboard.general.string = shareLink(sessionId: controller.sessionID)
                } label: {
                    Label("Copy link", systemImage: "doc.on.doc")
                }
                if controller.role == .reader {
                    Button {
                        controller.requestEdit()
                    } label: {
                        Label("Ask for edit access", systemImage: "hand.raised")
                    }
                }
            } label: {
                Image(systemName: "ellipsis.circle")
                    .frame(width: 32, height: 32)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(SwiftUI.Color(uiColor: .secondarySystemFill))
    }

    private var title: String {
        controller.sharer.isEmpty
            ? String(localized: "Shared session")
            : String(localized: "\(controller.sharer)'s session")
    }

    private var subtitle: String {
        switch controller.link {
        case .joining: return String(localized: "Joining…")
        case .down: return String(localized: "Connection lost, reconnecting…")
        case .ended(let reason): return reason
        case .up:
            var parts = [controller.role == .editor
                ? String(localized: "Can edit") : String(localized: "Can view")]
            if controller.role == .editor {
                parts.append(controller.running
                    ? String(localized: "keys go to the running command")
                    : String(localized: "Return runs the line"))
            }
            if !controller.viewers.isEmpty {
                parts.append(String(localized: "\(controller.viewers.count) others watching"))
            }
            return parts.joined(separator: " · ")
        }
    }

    private var linkColor: SwiftUI.Color {
        switch controller.link {
        case .up: return Theme.linkUp
        case .down: return Theme.linkDown
        case .joining: return .yellow
        case .ended: return .gray
        }
    }

    @ViewBuilder
    private var bottom: some View {
        if case .ended = controller.link {
            EmptyView()
        } else if controller.role == .editor {
            VStack(spacing: 0) {
                if !controller.running && !controller.pendingLine.isEmpty {
                    Text(verbatim: "$ \(controller.pendingLine)")
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 12)
                        .padding(.top, 4)
                }
                KeyRow(controller: controller, quickCommands: [])
                inputBar
            }
        } else {
            HStack {
                Label("Watching", systemImage: "eye")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    controller.requestEdit()
                } label: {
                    Text(controller.editRequested ? LocalizedStringKey("Asked for edit access") : LocalizedStringKey("Ask for edit access"))
                }
                .buttonStyle(.bordered)
                .disabled(controller.editRequested)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
    }

    private var inputBar: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextField(String(localized: "Type here"), text: $text, axis: .vertical)
                .lineLimit(1...5)
                .submitLabel(.send)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .background(SwiftUI.Color(uiColor: .secondarySystemFill), in: RoundedRectangle(cornerRadius: 18))
                .onChange(of: text) { _, value in
                    if value.hasSuffix("\n") {
                        text = String(value.dropLast())
                        send()
                    }
                }
            Button(action: hideKeyboard) {
                Image(systemName: "keyboard.chevron.compact.down")
                    .font(.body.weight(.semibold))
                    .frame(width: 38, height: 38)
                    .background(SwiftUI.Color(uiColor: .tertiarySystemFill), in: Circle())
            }
            .foregroundStyle(.primary)
            Button(action: send) {
                Image(systemName: text.isEmpty ? "return" : "arrow.up")
                    .font(.body.weight(.semibold))
                    .frame(width: 38, height: 38)
                    .background(Theme.accent, in: Circle())
                    .foregroundStyle(.white)
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
    }

    private func send() {
        controller.sendText(text, submit: true)
        text = ""
    }
}

private struct ViewerTerminalHost: UIViewRepresentable {
    let controller: ViewerController

    func makeUIView(context: Context) -> TerminalView {
        controller.terminalView
    }

    func updateUIView(_ view: TerminalView, context: Context) {}
}

/// Asks for a shared session's link (filled in from the clipboard when it holds one).
struct OpenSharedSessionView: View {
    let open: (String) -> Void
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Link to a shared session", text: $text, axis: .vertical)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    PasteButton(payloadType: String.self) { strings in
                        if let first = strings.first { text = first }
                    }
                } footer: {
                    if model.accountEmail == nil {
                        Text("Sign in (in Settings) to watch shared sessions.")
                    } else {
                        Text("Paste the link someone shared from Ferry.")
                    }
                }
            }
            .navigationTitle("Open shared session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Open") {
                        if let id = sharedSessionId(text: text) {
                            dismiss()
                            open(id)
                        }
                    }
                    .disabled(sharedSessionId(text: text) == nil || model.accountEmail == nil)
                }
            }
        }
        .presentationDetents([.medium])
    }
}

/// A shared session to show full screen.
struct WatchedSession: Identifiable {
    let id: String
}
