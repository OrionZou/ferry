import SwiftTerm
import SwiftUI
import UIKit

/// Where the key row and the input bar send what is typed.
protocol KeySink: AnyObject {
    func sendKey(_ bytes: [UInt8])
    @MainActor func sendText(_ text: String, submit: Bool)
}

/// One attached session: the terminal view, the session in the Rust core, and what the
/// screen shows about the link.
final class TerminalController: NSObject, ObservableObject, TerminalViewDelegate, SessionListener,
    KeySink, @unchecked Sendable
{
    enum Link: Equatable {
        case connecting
        case up
        case down
        case ended(String)
    }

    @MainActor @Published private(set) var link = Link.connecting
    @MainActor @Published private(set) var notice: String?

    let terminalView: TerminalView
    let sessionName: String
    let host: FerryHost
    private var session: FerrySession?
    private var pendingOutput = Data()
    /// When attaching began, and whether output came since (read under `outputLock`), for the
    /// connection timing log.
    private var attachStarted: Date?
    private var sawOutput = false
    private var flushScheduled = false
    private let outputLock = NSLock()

    init(host: FerryHost, sessionName: String, fontSize: CGFloat) {
        self.host = host
        self.sessionName = sessionName
        terminalView = TerminalView(frame: CGRect(x: 0, y: 0, width: 390, height: 600))
        super.init()
        terminalView.terminalDelegate = self
        applyPalette(dark: true)
        // No keyboard comes up for the terminal: typing goes through the input bar below it
        // (system keyboard, input methods, dictation). The terminal still takes focus, so that
        // long-pressing selects text to copy.
        terminalView.inputView = UIView(frame: .zero)
        terminalView.inputAccessoryView = nil
        setFontSize(fontSize)
    }

    /// The terminal's colors, which follow the app's light or dark appearance.
    @MainActor @Published private(set) var palette = Theme.darkTerminal

    @MainActor
    func applyPalette(dark: Bool) {
        let palette = Theme.terminal(dark: dark)
        self.palette = palette
        terminalView.nativeBackgroundColor = palette.background
        terminalView.nativeForegroundColor = palette.foreground
        terminalView.caretColor = palette.caret
        terminalView.keyboardAppearance = dark ? .dark : .light
        terminalView.installColors(palette.ansi.map { red, green, blue in
            SwiftTerm.Color(red: UInt16(red) * 257, green: UInt16(green) * 257, blue: UInt16(blue) * 257)
        })
    }

    func setFontSize(_ size: CGFloat) {
        terminalView.font = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
    }

    /// Attaches, at the terminal's current size.
    @MainActor
    func start() {
        guard session == nil else { return }
        attachStarted = Date()
        let size = terminalView.terminalStateSnapshot().dimensions
        let lang = Locale.preferredLanguages.first?.hasPrefix("zh") == true ? "zh_CN.UTF-8" : "en_US.UTF-8"
        session = host.attach(
            config: AttachConfig(
                session: sessionName,
                cols: UInt16(clamping: size.cols),
                rows: UInt16(clamping: size.rows),
                historyBytes: 256 * 1024,
                lang: lang,
                udp: true
            ),
            listener: self
        )
    }

    /// The user turned to this session: it takes this iPhone's size.
    func focus() {
        session?.focus()
    }

    func detach() {
        session?.detach()
    }

    /// Shares the attached session; nil until it is attached.
    func share(account: ShareAccount, link: AccountLink, listener: ShareListener) -> SessionShare? {
        session?.share(account: account, link: link, listener: listener)
    }

    /// Sends text as typed or, when it has several lines and the program asked for it, as a
    /// bracketed paste; `submit` presses Return after it.
    @MainActor
    func sendText(_ text: String, submit: Bool) {
        var bytes: [UInt8] = []
        let multiline = text.contains("\n")
        if multiline && terminalView.terminalStateSnapshot().bracketedPasteMode {
            bytes += Array("\u{1b}[200~".utf8) + Array(text.utf8) + Array("\u{1b}[201~".utf8)
        } else {
            bytes += Array(text.replacingOccurrences(of: "\n", with: "\r").utf8)
        }
        if submit { bytes.append(13) }
        session?.sendInput(data: Data(bytes))
    }

    /// The session's text so far: its history and the screen.
    @MainActor
    func bufferText() -> String {
        String(decoding: terminalView.getBufferAsData(), as: UTF8.self)
    }

    func sendKey(_ bytes: [UInt8]) {
        session?.sendInput(data: Data(bytes))
    }

    // MARK: SessionListener (called on the session's thread)

    func onOutput(data: Data) {
        outputLock.lock()
        if !sawOutput, let attachStarted {
            sawOutput = true
            Log.connect.notice("\(self.sessionName, privacy: .public): first output \(AppModel.elapsed(since: attachStarted), privacy: .public) after attaching began")
        }
        pendingOutput.append(data)
        let schedule = !flushScheduled
        flushScheduled = true
        outputLock.unlock()
        if schedule {
            DispatchQueue.main.async { self.flushOutput() }
        }
    }

    private func flushOutput() {
        outputLock.lock()
        let bytes = pendingOutput
        pendingOutput = Data()
        flushScheduled = false
        outputLock.unlock()
        if !bytes.isEmpty {
            terminalView.feed(byteArray: ArraySlice([UInt8](bytes)))
        }
    }

    func onAttached() {
        if let attachStarted {
            Log.connect.notice("\(self.sessionName, privacy: .public): attached \(AppModel.elapsed(since: attachStarted), privacy: .public) after attaching began")
        }
        DispatchQueue.main.async {
            if self.link == .connecting { self.link = .up }
        }
    }

    func onLink(up: Bool) {
        DispatchQueue.main.async {
            if case .ended = self.link { return }
            self.link = up ? .up : .down
            if up { self.notice = nil }
        }
    }

    func onNotice(message: String) {
        DispatchQueue.main.async { self.notice = message }
    }

    func onEnded(end: SessionEnd) {
        let text: String
        switch end {
        case .exited(let code):
            text = String(localized: "The session ended (exit code \(code)).")
        case .detached:
            text = String(localized: "Detached. The session keeps running.")
        case .failed(let error):
            text = error.message
        }
        DispatchQueue.main.async {
            self.flushOutput()
            self.link = .ended(text)
        }
    }

    // MARK: TerminalViewDelegate

    func send(source: TerminalView, data: ArraySlice<UInt8>) {
        session?.sendInput(data: Data(data))
    }

    func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) {
        session?.resize(cols: UInt16(clamping: newCols), rows: UInt16(clamping: newRows))
    }

    func setTerminalTitle(source: TerminalView, title: String) {}

    func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}

    func scrolled(source: TerminalView, position: Double) {}

    func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
        if let url = URL(string: link), url.scheme == "http" || url.scheme == "https" {
            UIApplication.shared.open(url)
        }
    }

    func bell(source: TerminalView) {
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
    }

    func clipboardCopy(source: TerminalView, content: Data) {
        if let text = String(data: content, encoding: .utf8) {
            UIPasteboard.general.string = text
        }
    }

    func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}

    func notification(source: TerminalView, title: String, body: String) {}
}
