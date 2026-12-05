import SwiftUI

/// Sharing the session on screen: start or stop, the link, who may open it, and the viewers.
struct ShareSheet: View {
    @ObservedObject var sharing: ShareController
    let terminal: TerminalController
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var inviteText = ""
    @State private var inviteRole = ShareRole.reader
    @State private var copied = false

    var body: some View {
        NavigationStack {
            Form {
                switch sharing.state {
                case .off, .ended:
                    startSection
                case .starting:
                    Section {
                        HStack {
                            ProgressView()
                            Text("Starting to share…")
                                .foregroundStyle(.secondary)
                        }
                    }
                case .on(let link):
                    linkSection(link)
                    accessSection
                    viewersSection
                    inviteSection
                    Section {
                        Button(role: .destructive) {
                            sharing.stop()
                        } label: {
                            Label("Stop sharing", systemImage: "stop.circle")
                        }
                    }
                }
            }
            .navigationTitle("Share session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .alert(
                "Sharing",
                isPresented: Binding(
                    get: { sharing.notice != nil },
                    set: { if !$0 { sharing.notice = nil } }
                )
            ) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(sharing.notice ?? "")
            }
        }
        .presentationDetents([.medium, .large])
    }

    @ViewBuilder
    private var startSection: some View {
        Section {
            if model.accountEmail == nil {
                Text("Sign in (in Settings) to share sessions.")
                    .foregroundStyle(.secondary)
            } else {
                Button {
                    sharing.start(terminal: terminal, model: model)
                } label: {
                    Label("Share this session", systemImage: "person.2.wave.2")
                }
            }
        } footer: {
            Text("Anyone signed in to Ferry who has the link can watch, in Ferry or in a browser. You decide who may type. Sharing pauses while Ferry is in the background.")
        }
        if case .ended(let reason) = sharing.state {
            Section {
                Text(reason)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func linkSection(_ link: String) -> some View {
        Section {
            Text(verbatim: link)
                .font(.footnote.monospaced())
                .textSelection(.enabled)
            HStack {
                Button {
                    UIPasteboard.general.string = link
                    copied = true
                    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
                } label: {
                    Label(copied ? LocalizedStringKey("Copied") : LocalizedStringKey("Copy link"), systemImage: copied ? "checkmark" : "doc.on.doc")
                }
                .buttonStyle(.borderless)
                Spacer()
                if let url = URL(string: link) {
                    ShareLink(item: url) {
                        Label("Send", systemImage: "square.and.arrow.up")
                    }
                    .buttonStyle(.borderless)
                }
            }
        } header: {
            Text("Link")
        }
    }

    private var accessSection: some View {
        Section {
            Picker("Anyone with the link", selection: Binding(
                get: { LinkAccess(sharing.linkRole) },
                set: { sharing.setLinkRole($0.role) }
            )) {
                Text("Can view").tag(LinkAccess.view)
                Text("Can edit").tag(LinkAccess.edit)
                Text("Only invited").tag(LinkAccess.closed)
            }
        }
    }

    private var viewersSection: some View {
        Section {
            if sharing.participants.isEmpty {
                Text("Nobody has opened the link yet.")
                    .foregroundStyle(.secondary)
            }
            ForEach(sharing.participants, id: \.userId) { participant in
                HStack {
                    Circle()
                        .fill(participant.present ? Theme.linkUp : SwiftUI.Color.gray.opacity(0.5))
                        .frame(width: 8, height: 8)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(verbatim: participant.name.isEmpty ? (participant.email ?? "?") : participant.name)
                        if let email = participant.email, !participant.name.isEmpty {
                            Text(verbatim: email)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    Spacer()
                    Menu {
                        Button {
                            sharing.setRole(participant, .reader)
                        } label: {
                            Label("Can view", systemImage: participant.role == .reader ? "checkmark" : "eye")
                        }
                        Button {
                            sharing.setRole(participant, .editor)
                        } label: {
                            Label("Can edit", systemImage: participant.role == .editor ? "checkmark" : "keyboard")
                        }
                        if participant.participantId.isEmpty {
                            Button(role: .destructive) {
                                sharing.remove(participant)
                            } label: {
                                Label("Remove", systemImage: "person.badge.minus")
                            }
                        }
                    } label: {
                        Text(participant.role.title)
                            .font(.callout)
                    }
                }
            }
            ForEach(sharing.requests, id: \.requestId) { request in
                HStack {
                    Text("\(request.name.isEmpty ? String(localized: "A viewer") : request.name) asks for edit access")
                        .font(.callout)
                    Spacer()
                    Button("Allow") { sharing.answer(request, approve: true) }
                        .buttonStyle(.borderless)
                    Button("Decline") { sharing.answer(request, approve: false) }
                        .buttonStyle(.borderless)
                        .tint(.secondary)
                }
            }
        } header: {
            Text("Viewers")
        }
    }

    private var inviteSection: some View {
        Section {
            TextField("Email addresses", text: $inviteText)
                .keyboardType(.emailAddress)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
            Picker("Role", selection: $inviteRole) {
                Text("Can view").tag(ShareRole.reader)
                Text("Can edit").tag(ShareRole.editor)
            }
            Button("Invite") {
                let emails = inviteText
                    .split(whereSeparator: { $0 == "," || $0 == " " || $0 == "\n" || $0 == "，" })
                    .map(String.init)
                    .filter { $0.contains("@") }
                guard !emails.isEmpty else { return }
                sharing.invite(emails, role: inviteRole)
                inviteText = ""
            }
            .disabled(!inviteText.contains("@"))
        } header: {
            Text("Invite accounts")
        } footer: {
            Text("Invited accounts can join even when the link is limited to invited accounts.")
        }
    }
}

/// What anyone with the link may do.
private enum LinkAccess: Hashable {
    case view, edit, closed

    init(_ role: ShareRole?) {
        switch role {
        case .reader: self = .view
        case .editor: self = .edit
        case nil: self = .closed
        }
    }

    var role: ShareRole? {
        switch self {
        case .view: return .reader
        case .edit: return .editor
        case .closed: return nil
        }
    }
}
