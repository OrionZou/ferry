import SwiftUI

/// A host's ferry-remote sessions: open one, start a new one, or end one.
struct SessionsView: View {
    let target: HostTarget
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var quickCommands: QuickCommandStore

    private enum Phase {
        case connecting
        case failed(FerryError)
        case ready(HostStatus, address: String)
    }

    @State private var phase = Phase.connecting
    @State private var opened: OpenedSession?
    @State private var askingName = false
    @State private var newName = ""
    @State private var actionError: String?

    var body: some View {
        content
            .navigationTitle(target.name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        newName = suggestedName
                        askingName = true
                    } label: {
                        Image(systemName: "plus")
                    }
                    .disabled(!isReady)
                }
            }
            .task { await load() }
            .refreshable { await load() }
            .fullScreenCover(item: $opened, onDismiss: { Task { await load() } }) { session in
                TerminalScreen(target: target, host: session.host, session: session.name, hostname: session.hostname)
                    .environmentObject(model)
                    .environmentObject(quickCommands)
            }
            .alert("New session", isPresented: $askingName) {
                TextField("Name", text: $newName)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                Button("Open") { open(newName) }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Letters, digits, “.”, “_” and “-”.")
            }
            .alert(
                "Could not end the session",
                isPresented: Binding(get: { actionError != nil }, set: { if !$0 { actionError = nil } })
            ) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(actionError ?? "")
            }
    }

    @ViewBuilder
    private var content: some View {
        switch phase {
        case .connecting:
            VStack(spacing: 12) {
                ProgressView()
                Text("Connecting to \(target.name)…").foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let error):
            FailureView(target: target, error: error) {
                Task { await load() }
            }
        case .ready(let status, let address):
            List {
                Section {
                    if status.sessions.isEmpty {
                        Text("No sessions yet. Tap + to start one.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(sortedSessions(status)) { session in
                        Button {
                            open(session.name)
                        } label: {
                            SessionRow(session: session)
                        }
                        .swipeActions {
                            Button(role: .destructive) {
                                kill(session.name)
                            } label: {
                                Label("End", systemImage: "xmark")
                            }
                        }
                    }
                } footer: {
                    Text(verbatim: "\(status.hostname) · \(status.os) \(status.arch) · \(address) · ferry-remote \(status.workerVersion ?? "?")")
                }
            }
        }
    }

    private var isReady: Bool {
        if case .ready = phase { return true }
        return false
    }

    private var suggestedName: String {
        var name = "iphone"
        if case .ready(let status, _) = phase {
            var index = 2
            while status.sessions.contains(where: { $0.name == name }) {
                name = "iphone-\(index)"
                index += 1
            }
        }
        return name
    }

    private func sortedSessions(_ status: HostStatus) -> [SessionSummary] {
        status.sessions.sorted { left, right in
            if left.exited != right.exited { return !left.exited }
            return left.lastOutputUnix > right.lastOutputUnix
        }
    }

    private func load() async {
        if case .ready = phase {} else { phase = .connecting }
        do {
            let (_, status, address) = try await model.connect(target)
            phase = .ready(status, address: address)
            if let auto = model.autoOpen, auto.target.id == target.id {
                model.autoOpen = nil
                if let session = auto.session { open(session) }
            }
        } catch let error as FerryError {
            phase = .failed(error)
        } catch {
            phase = .failed(.Failed(message: error.localizedDescription))
        }
    }

    private func open(_ name: String) {
        let name = name.trimmingCharacters(in: .whitespaces)
        guard isValidSessionName(name: name), let host = model.connection(for: target) else { return }
        var hostname: String?
        if case .ready(let status, _) = phase { hostname = status.hostname }
        opened = OpenedSession(name: name, host: host, hostname: hostname)
    }

    private func kill(_ name: String) {
        guard let host = model.connection(for: target) else { return }
        Task {
            do {
                try await Task.detached { try host.killSession(name: name) }.value
            } catch {
                actionError = (error as? FerryError)?.message ?? error.localizedDescription
            }
            await load()
        }
    }
}

struct OpenedSession: Identifiable {
    var id: String { name }
    let name: String
    let host: FerryHost
    let hostname: String?
}

extension SessionSummary: Identifiable {
    public var id: String { name }
}

private struct SessionRow: View {
    let session: SessionSummary

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: session.exited ? "stop.circle" : (session.busy ? "play.circle.fill" : "terminal"))
                .font(.title3)
                .foregroundStyle(session.exited ? Color.secondary : Theme.accent)
                .frame(width: 28)
            VStack(alignment: .leading, spacing: 2) {
                Text(session.name).font(.body.weight(.medium)).foregroundStyle(.primary)
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            if session.attachedClients > 0 {
                Label("\(session.attachedClients)", systemImage: "display")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var detail: String {
        var parts: [String] = []
        if session.exited {
            parts.append(String(localized: "Exited"))
        } else if session.busy {
            parts.append(String(localized: "Running a command"))
        } else {
            parts.append(String(localized: "Idle"))
        }
        if session.lastOutputUnix > 0 {
            let date = Date(timeIntervalSince1970: TimeInterval(session.lastOutputUnix))
            parts.append(date.formatted(.relative(presentation: .named)))
        }
        return parts.joined(separator: " · ")
    }
}

/// Why connecting failed, and what to do about it.
private struct FailureView: View {
    let target: HostTarget
    let error: FerryError
    let retry: () -> Void
    @EnvironmentObject private var model: AppModel

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                switch error {
                case .AuthFailed:
                    Label("\(target.user)@\(target.name) does not let this iPhone in yet", systemImage: "key")
                        .font(.headline)
                    Text("Run this on the host (or add the key to ~/.ssh/authorized_keys yourself), then try again:")
                        .foregroundStyle(.secondary)
                    Text(model.authorizeCommand)
                        .font(.system(.caption, design: .monospaced))
                        .textSelection(.enabled)
                        .padding(10)
                        .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 8))
                    Button {
                        UIPasteboard.general.string = model.authorizeCommand
                    } label: {
                        Label("Copy command", systemImage: "doc.on.doc")
                    }
                    .buttonStyle(.bordered)
                case .HostKeyChanged(let message):
                    Label("The host's key changed", systemImage: "exclamationmark.shield")
                        .font(.headline)
                        .foregroundStyle(Theme.linkDown)
                    Text("This can mean the host was reinstalled, or that someone is in the middle. Only trust the new key if you know why it changed.")
                        .foregroundStyle(.secondary)
                    Text(message).font(.caption).foregroundStyle(.secondary)
                    Button("Trust the new key", role: .destructive) {
                        model.trustNewHostKey(for: target)
                        retry()
                    }
                    .buttonStyle(.bordered)
                case .WorkerMissing:
                    Label("ferry-remote is not installed on this host", systemImage: "shippingbox")
                        .font(.headline)
                    Text("Connect to it once from Ferry on a computer (Remote hosts panel), which installs it, then try again.")
                        .foregroundStyle(.secondary)
                case .Failed(let message):
                    Label("Could not connect", systemImage: "wifi.exclamationmark")
                        .font(.headline)
                    Text(message).foregroundStyle(.secondary)
                    Text(verbatim: "\(String(localized: "Tried:")) \(target.addresses.joined(separator: ", ")):\(String(target.port))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Button("Try again", action: retry)
                    .buttonStyle(.borderedProminent)
            }
            .padding()
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}
