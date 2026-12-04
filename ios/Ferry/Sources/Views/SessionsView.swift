import SwiftUI

/// A host's ferry-remote sessions, as cards with their last lines: open one, start a new one,
/// or end one. When the host does not let this iPhone in yet, pairing (for the account's
/// computers) or a one-time password (for other hosts) comes up.
struct SessionsView: View {
    let target: HostTarget
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var quickCommands: QuickCommandStore
    @Environment(\.dismiss) private var dismiss

    private enum Phase {
        case connecting
        case failed(FerryError)
        case ready(HostStatus, address: String)
    }

    @State private var phase = Phase.connecting
    @State private var previews: [String: [String]] = [:]
    @State private var opened: OpenedTerminal?
    @State private var askingName = false
    @State private var newName = ""
    @State private var actionError: String?
    @State private var pairing = false
    @State private var askingPassword = false
    /// Pairing or the password came up once already for this visit.
    @State private var offeredAccess = false
    @State private var confirmingUnpair = false
    @State private var editingConnection = false

    /// The target as it is now: its connection settings may have changed since it was opened.
    private var liveTarget: HostTarget {
        model.target(id: target.id) ?? target
    }

    var body: some View {
        ScrollView {
            content
                .padding(.vertical, 12)
        }
        .background(Color(uiColor: .systemGroupedBackground))
        .navigationTitle(liveTarget.name)
        .navigationBarTitleDisplayMode(.large)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Button {
                        newName = suggestedName
                        askingName = true
                    } label: {
                        Label("New session", systemImage: "plus")
                    }
                    .disabled(!isReady)
                    Button {
                        editingConnection = true
                    } label: {
                        Label("Connection settings", systemImage: "slider.horizontal.3")
                    }
                    Divider()
                    if model.isPaired(target) {
                        Button(role: .destructive) {
                            confirmingUnpair = true
                        } label: {
                            Label(target.source == .device ? "Unpair" : "Forget this iPhone's access", systemImage: "link.badge.minus")
                        }
                    }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
            }
        }
        .task { await load() }
        .refreshable { await load() }
        .fullScreenCover(item: $opened, onDismiss: { Task { await load() } }) { terminal in
            TerminalScreen(target: target, host: terminal.host, session: terminal.session, hostname: terminal.hostname)
                .environmentObject(model)
                .environmentObject(quickCommands)
        }
        .sheet(isPresented: $pairing) {
            PairingView(target: target) { approved in
                if approved { Task { await load() } }
            }
            .environmentObject(model)
        }
        .sheet(isPresented: $editingConnection) {
            ConnectionSettingsView(target: liveTarget) {
                phase = .connecting
                Task { await load() }
            }
            .environmentObject(model)
        }
        .sheet(isPresented: $askingPassword) {
            PasswordPairingView(target: target) { installed in
                if installed { Task { await load() } }
            }
            .environmentObject(model)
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
        .confirmationDialog(
            target.source == .device
                ? "Unpairing takes this iPhone's key off \(target.name)."
                : "This iPhone forgets that it may connect to \(target.name). Its key stays in authorized_keys there.",
            isPresented: $confirmingUnpair,
            titleVisibility: .visible
        ) {
            Button(target.source == .device ? "Unpair" : "Forget", role: .destructive) {
                Task {
                    await model.unpair(target)
                    dismiss()
                }
            }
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
            .frame(maxWidth: .infinity)
            .padding(.top, 80)
        case .failed(let error):
            FailureView(target: target, error: error) {
                Task { await load() }
            } pair: {
                pairing = true
            } password: {
                askingPassword = true
            }
        case .ready(let status, let address):
            VStack(alignment: .leading, spacing: 14) {
                if status.sessions.isEmpty {
                    VStack(spacing: 14) {
                        Image(systemName: "terminal")
                            .font(.system(size: 40, weight: .light))
                            .foregroundStyle(.secondary)
                        Text("No sessions yet").font(.headline)
                        Button {
                            open(suggestedName)
                        } label: {
                            Label("Start a session", systemImage: "plus")
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.top, 60)
                }
                ForEach(sortedSessions(status)) { session in
                    Button {
                        open(session.name)
                    } label: {
                        SessionCard(session: session, preview: previews[session.name] ?? [])
                    }
                    .buttonStyle(.plain)
                    .contextMenu {
                        Button(role: .destructive) {
                            kill(session.name)
                        } label: {
                            Label("End session", systemImage: "xmark.circle")
                        }
                    }
                }
                .padding(.horizontal, 16)
                Text(verbatim: "\(status.hostname) · \(status.os) \(status.arch) · \(address) · ferry-remote \(status.workerVersion ?? "?")")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
                    .padding(.horizontal, 20)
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
            let (host, status, address) = try await model.connect(liveTarget)
            phase = .ready(status, address: address)
            if let auto = model.autoOpen, auto.target.id == target.id {
                model.autoOpen = nil
                if let session = auto.session { open(session) }
            }
            let names = status.sessions.filter { !$0.exited }.map(\.name)
            previews = await model.previews(on: host, names: names)
            model.noteSessions(target, status.sessions, previews: previews)
        } catch let error as FerryError {
            phase = .failed(error)
            if case .AuthFailed = error, !offeredAccess {
                offeredAccess = true
                if target.source == .device, model.device(for: target) != nil {
                    pairing = true
                } else {
                    askingPassword = true
                }
            }
        } catch {
            phase = .failed(.Failed(message: error.localizedDescription))
        }
    }

    private func open(_ name: String) {
        let name = name.trimmingCharacters(in: .whitespaces)
        guard isValidSessionName(name: name), let host = model.connection(for: target) else { return }
        var hostname: String?
        if case .ready(let status, _) = phase { hostname = status.hostname }
        model.noteOpened(target, session: name)
        opened = OpenedTerminal(target: target, host: host, session: name, hostname: hostname)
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

extension SessionSummary: Identifiable {
    public var id: String { name }
}

/// A session: its name, whether a program runs, when it last printed, and its last lines.
private struct SessionCard: View {
    let session: SessionSummary
    let preview: [String]

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Text(session.name).font(.headline)
                StatusBadge(session: session)
                Spacer()
                if session.attachedClients > 0 {
                    Label("\(session.attachedClients)", systemImage: "display")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .labelStyle(.titleAndIcon)
                }
                if session.lastOutputUnix > 0 {
                    Text(Date(timeIntervalSince1970: TimeInterval(session.lastOutputUnix)), format: .relative(presentation: .named))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            if !preview.isEmpty {
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(preview.enumerated()), id: \.offset) { _, line in
                        Text(line)
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(uiColor: .tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            }
        }
        .padding(14)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .contentShape(Rectangle())
    }
}

private struct StatusBadge: View {
    let session: SessionSummary

    var body: some View {
        Text(text)
            .font(.caption2.weight(.semibold))
            .padding(.horizontal, 7)
            .padding(.vertical, 3)
            .background(color.opacity(0.15), in: Capsule())
            .foregroundStyle(color)
    }

    private var text: String {
        if session.exited { return String(localized: "Exited") }
        if session.busy { return String(localized: "Running") }
        return String(localized: "Idle")
    }

    private var color: Color {
        if session.exited { return .gray }
        if session.busy { return Theme.accent }
        return Theme.linkUp
    }
}

/// Why connecting failed, and what to do about it.
private struct FailureView: View {
    let target: HostTarget
    let error: FerryError
    let retry: () -> Void
    let pair: () -> Void
    let password: () -> Void
    @EnvironmentObject private var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            switch error {
            case .AuthFailed, .PasswordRejected:
                Label("This iPhone is not paired with \(target.name) yet", systemImage: "link.badge.plus")
                    .font(.headline)
                if target.source == .device, model.device(for: target) != nil {
                    Text("Ferry on \(target.name) asks you to allow it, once.")
                        .foregroundStyle(.secondary)
                    Button("Pair", action: pair).buttonStyle(.borderedProminent)
                } else {
                    Text("Log in once with the password of \(target.user); this iPhone's key is then added for it.")
                        .foregroundStyle(.secondary)
                    Button("Enter password", action: password).buttonStyle(.borderedProminent)
                }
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
            Button("Try again", action: retry).buttonStyle(.bordered)
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .padding(.horizontal, 16)
    }
}
