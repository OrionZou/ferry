import SwiftUI

/// The first screen: recent sessions to go back to, the account's computers, and other hosts.
struct HomeView: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var quickCommands: QuickCommandStore
    @State private var path: [HostTarget] = []
    @State private var showingAdd = false
    @State private var showingSettings = false
    @State private var opened: OpenedTerminal?
    @State private var openingRecent: String?
    @State private var recentError: String?
    @State private var editingConnection: HostTarget?
    @State private var openingShared = false
    @State private var watching: WatchedSession?

    var body: some View {
        NavigationStack(path: $path) {
            ScrollView {
                VStack(alignment: .leading, spacing: 28) {
                    if !model.recentSessions.isEmpty {
                        recentSection
                    }
                    devicesSection
                    otherHostsSection
                }
                .padding(.vertical, 12)
            }
            .background(Color(uiColor: .systemGroupedBackground))
            .navigationTitle("Ferry")
            .navigationDestination(for: HostTarget.self) { target in
                SessionsView(target: target)
            }
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button {
                        openingShared = true
                    } label: {
                        Image(systemName: "person.2.wave.2")
                    }
                    .accessibilityLabel(Text("Open shared session"))
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showingSettings = true
                    } label: {
                        Image(systemName: "gearshape")
                    }
                    .accessibilityLabel(Text("Settings"))
                }
            }
            .refreshable { await model.refreshDevices() }
            .onAppear {
                if let target = model.autoOpen?.target, path.isEmpty {
                    path = [target]
                }
                #if DEBUG
                if let watch = TestHooks.watch, !TestHooks.watchOpened,
                   let id = sharedSessionId(text: watch)
                {
                    TestHooks.watchOpened = true
                    watching = WatchedSession(id: id)
                }
                #endif
            }
            .sheet(isPresented: $showingAdd) { AddHostView() }
            .sheet(isPresented: $openingShared) {
                OpenSharedSessionView { id in
                    // Shown once this sheet is gone.
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) {
                        watching = WatchedSession(id: id)
                    }
                }
                .environmentObject(model)
            }
            .fullScreenCover(item: $watching) { session in
                SharedSessionScreen(sessionID: session.id)
                    .environmentObject(model)
                    .environmentObject(quickCommands)
            }
            // Share links (`ferry://shared_session/<id>`) open the session.
            .onOpenURL { url in
                guard url.host() == "shared_session" || url.path().contains("shared_session"),
                      let id = sharedSessionId(text: url.absoluteString)
                else { return }
                opened = nil
                watching = WatchedSession(id: id)
            }
            .sheet(item: $editingConnection) { target in
                ConnectionSettingsView(target: target) {}
                    .environmentObject(model)
            }
            .sheet(isPresented: $showingSettings) {
                SettingsView()
                    .environmentObject(model)
                    .environmentObject(quickCommands)
            }
            .fullScreenCover(item: $opened) { terminal in
                TerminalScreen(
                    target: terminal.target,
                    host: terminal.host,
                    session: terminal.session,
                    hostname: terminal.hostname
                )
                .environmentObject(model)
                .environmentObject(quickCommands)
            }
            .alert(
                "Could not open the session",
                isPresented: Binding(get: { recentError != nil }, set: { if !$0 { recentError = nil } })
            ) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(recentError ?? "")
            }
        }
    }

    // MARK: Sections

    private var recentSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            SectionTitle("Recent sessions")
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 12) {
                    ForEach(model.recentSessions) { item in
                        Button {
                            openRecent(item)
                        } label: {
                            RecentCard(item: item, opening: openingRecent == item.id)
                        }
                        .buttonStyle(.plain)
                        .contextMenu {
                            Button(role: .destructive) {
                                model.removeRecent(item)
                            } label: {
                                Label("Remove from recent", systemImage: "minus.circle")
                            }
                        }
                    }
                }
                .padding(.horizontal, 20)
            }
        }
    }

    @ViewBuilder
    private var devicesSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            SectionTitle("My devices")
            if model.accountEmail == nil {
                Button {
                    showingSettings = true
                } label: {
                    CardRow(
                        icon: "person.crop.circle",
                        title: String(localized: "Sign in to see your devices"),
                        subtitle: String(localized: "Your computers running Ferry show up here once you sign in with the same account."),
                        trailing: nil
                    )
                }
                .buttonStyle(.plain)
                .padding(.horizontal, 16)
            } else if model.targets.devices.isEmpty {
                Text(model.loadingDevices ? "Loading…" : "No other Ferry installations on this account.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 20)
            } else {
                CardGroup {
                    ForEach(model.targets.devices) { target in
                        NavigationLink(value: target) {
                            DeviceRow(
                                target: target,
                                device: model.device(for: target),
                                online: model.isOnline(target),
                                paired: model.isPaired(target),
                                sessions: model.sessionCounts[target.id]
                            )
                        }
                        .buttonStyle(.plain)
                        .contextMenu {
                            Button {
                                editingConnection = target
                            } label: {
                                Label("Connection settings", systemImage: "slider.horizontal.3")
                            }
                        }
                    }
                }
            }
            if let error = model.devicesError {
                Text(error)
                    .font(.footnote)
                    .foregroundStyle(Theme.linkDown)
                    .padding(.horizontal, 20)
            }
        }
    }

    private var otherHostsSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            SectionTitle("Other hosts")
            CardGroup {
                ForEach(model.targets.manual) { target in
                    NavigationLink(value: target) {
                        DeviceRow(
                            target: target,
                            device: nil,
                            online: model.isOnline(target),
                            paired: model.isPaired(target),
                            sessions: model.sessionCounts[target.id]
                        )
                    }
                    .buttonStyle(.plain)
                    .contextMenu {
                        Button {
                            editingConnection = target
                        } label: {
                            Label("Connection settings", systemImage: "slider.horizontal.3")
                        }
                        Button(role: .destructive) {
                            if let index = model.savedHosts.firstIndex(where: { HostTarget(saved: $0).id == target.id }) {
                                model.removeHosts(at: IndexSet(integer: index))
                            }
                        } label: {
                            Label("Remove host", systemImage: "trash")
                        }
                    }
                }
                Button {
                    showingAdd = true
                } label: {
                    HStack(spacing: 14) {
                        Image(systemName: "plus.circle.fill")
                            .font(.title2)
                            .foregroundStyle(Theme.accent)
                            .frame(width: 34)
                        Text("Add host").foregroundStyle(Theme.accent)
                        Spacer()
                    }
                    .padding(.vertical, 12)
                    .padding(.horizontal, 14)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }

    private func openRecent(_ item: RecentSession) {
        guard openingRecent == nil else { return }
        guard let target = model.target(id: item.targetID) else {
            recentError = String(localized: "This host is no longer in the list.")
            return
        }
        openingRecent = item.id
        Task {
            defer { openingRecent = nil }
            do {
                let (host, status, _) = try await model.connect(target)
                opened = OpenedTerminal(target: target, host: host, session: item.session, hostname: status.hostname)
            } catch {
                // Pairing and passwords are handled on the host's page.
                path = [target]
            }
        }
    }
}

/// A terminal to show full screen.
struct OpenedTerminal: Identifiable {
    var id: String { "\(target.id)/\(session)" }
    let target: HostTarget
    let host: FerryHost
    let session: String
    let hostname: String?
}

// MARK: Building blocks

struct SectionTitle: View {
    let title: LocalizedStringKey
    init(_ title: LocalizedStringKey) { self.title = title }

    var body: some View {
        Text(title)
            .font(.title3.weight(.semibold))
            .padding(.horizontal, 20)
    }
}

/// Rows on one rounded card, with hairlines between them.
struct CardGroup<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(spacing: 0) {
            Group(subviews: content) { subviews in
                ForEach(Array(subviews.enumerated()), id: \.offset) { index, subview in
                    if index > 0 {
                        Divider().padding(.leading, 62)
                    }
                    subview
                }
            }
        }
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .padding(.horizontal, 16)
    }
}

struct CardRow: View {
    let icon: String
    let title: String
    let subtitle: String
    let trailing: String?

    var body: some View {
        HStack(spacing: 14) {
            Image(systemName: icon)
                .font(.title2)
                .foregroundStyle(Theme.accent)
                .frame(width: 34)
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.body.weight(.medium)).foregroundStyle(.primary)
                Text(subtitle).font(.footnote).foregroundStyle(.secondary)
            }
            Spacer()
            if let trailing {
                Text(trailing).font(.footnote).foregroundStyle(.secondary)
            }
        }
        .padding(14)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }
}

/// A computer or host: what it is, whether it is online, and whether this phone may connect.
struct DeviceRow: View {
    let target: HostTarget
    let device: Device?
    let online: Bool
    let paired: Bool
    let sessions: Int?

    var body: some View {
        HStack(spacing: 14) {
            ZStack(alignment: .bottomTrailing) {
                Image(systemName: icon)
                    .font(.title2)
                    .foregroundStyle(Theme.accent)
                    .frame(width: 34, height: 34)
                if device != nil || online {
                    Circle()
                        .fill(online ? Theme.linkUp : Color.gray.opacity(0.6))
                        .frame(width: 9, height: 9)
                        .overlay(Circle().stroke(Theme.card, lineWidth: 2))
                        .offset(x: 2, y: 2)
                }
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(target.name).font(.body.weight(.medium)).foregroundStyle(.primary)
                Text(subtitle).font(.footnote).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer()
            if !paired {
                Text("Pair")
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(Theme.accent.opacity(0.15), in: Capsule())
                    .foregroundStyle(Theme.accent)
            } else if let sessions {
                Text("\(sessions)")
                    .font(.footnote.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            Image(systemName: "chevron.right")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(.tertiary)
        }
        .padding(.vertical, 12)
        .padding(.horizontal, 14)
        .contentShape(Rectangle())
    }

    private var subtitle: String {
        guard let device, !online else { return target.subtitle }
        if let seen = device.lastSeenDate {
            return String(localized: "Offline · seen \(seen.formatted(.relative(presentation: .named)))")
        }
        return String(localized: "Offline")
    }

    private var icon: String {
        let os = (device?.os ?? "").lowercased()
        if os.contains("darwin") || os.contains("mac") { return "laptopcomputer" }
        if os.contains("windows") { return "pc" }
        return target.source == .device ? "desktopcomputer" : "server.rack"
    }
}

/// A recent session: where it is, how it is, and its last lines.
struct RecentCard: View {
    let item: RecentSession
    let opening: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Circle()
                    .fill(item.exited ? Color.gray : (item.busy ? Theme.accent : Theme.linkUp))
                    .frame(width: 8, height: 8)
                Text(item.session)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                Spacer(minLength: 0)
                if opening { ProgressView().controlSize(.small) }
            }
            Text(item.targetName)
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(1)
            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(previewLines.enumerated()), id: \.offset) { _, line in
                    Text(line)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, minHeight: 30, alignment: .topLeading)
        }
        .padding(12)
        .frame(width: 190, alignment: .leading)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    private var previewLines: [String] {
        item.preview.isEmpty ? [String(localized: "Opened \(item.lastOpened.formatted(.relative(presentation: .named)))")] : item.preview
    }
}

struct AddHostView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var host = ""
    @State private var port = "22"
    @State private var user = ""

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name (optional)", text: $name)
                    TextField("Host or IP address", text: $host)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    TextField("Port", text: $port)
                        .keyboardType(.numberPad)
                    TextField("User", text: $user)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                } footer: {
                    Text("For a server without Ferry. The first time, Ferry asks for the user's password once to let this iPhone's key in.")
                }
            }
            .navigationTitle("Add host")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") {
                        model.addHost(SavedHost(
                            name: name.trimmingCharacters(in: .whitespaces),
                            host: host.trimmingCharacters(in: .whitespaces),
                            port: UInt16(port) ?? 22,
                            user: user.trimmingCharacters(in: .whitespaces)
                        ))
                        dismiss()
                    }
                    .disabled(host.trimmingCharacters(in: .whitespaces).isEmpty
                        || user.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
    }
}
