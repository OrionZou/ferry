import SwiftUI

/// Settings → Quick commands: the rows, editing them, and importing a computer's.
struct QuickCommandsView: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var store: QuickCommandStore
    @State private var editing: QuickCommand?
    @State private var importing = false
    @State private var importStatus: String?

    var body: some View {
        List {
            Section {
                if store.rows.isEmpty {
                    Text("No quick commands yet.").foregroundStyle(.secondary)
                }
                ForEach(store.rows) { row in
                    Button {
                        editing = row
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            HStack {
                                Text(row.name).font(.body.monospaced().weight(.semibold))
                                Spacer()
                                Text(row.host == QuickCommandStore.anyHost ? String(localized: "Any host") : row.host)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                            Text(row.command)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                        .foregroundStyle(.primary)
                    }
                }
                .onDelete { store.remove(at: $0) }
            } footer: {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Typing a quick command (with any arguments) in a session on its host runs the full command instead; ⚡ above the keyboard lists them. Host “*” means every host without a row of its own.")
                    if model.accountEmail != nil {
                        Text("Synced with your account's computers running Ferry.")
                    }
                    if let error = store.syncError {
                        Text("Could not sync with your account: \(error)").foregroundStyle(.red)
                    }
                }
            }

            Section {
                Button {
                    editing = QuickCommand(name: "", host: QuickCommandStore.anyHost, command: "")
                } label: {
                    Label("Add quick command", systemImage: "plus")
                }
                Button {
                    importing = true
                } label: {
                    Label("Import from a computer's Ferry", systemImage: "square.and.arrow.down")
                }
                if let importStatus {
                    Text(importStatus).font(.footnote).foregroundStyle(.secondary)
                }
            }
        }
        .navigationTitle("Quick commands")
        .refreshable { store.sync() }
        .onAppear { store.sync() }
        .sheet(item: $editing) { row in
            QuickCommandEditor(row: row)
        }
        .confirmationDialog("Import quick commands from", isPresented: $importing, titleVisibility: .visible) {
            ForEach(model.targets.devices + model.targets.manual) { target in
                Button(target.name) { importFrom(target) }
            }
        }
    }

    private func importFrom(_ target: HostTarget) {
        importStatus = String(localized: "Reading quick commands on \(target.name)…")
        Task {
            do {
                let (host, _, _) = try await model.connect(target)
                let rows = try await Task.detached { try host.quickCommands() }.value
                let count = store.importRows(rows, hostName: target.name)
                importStatus = count == 0
                    ? String(localized: "\(target.name) has no quick commands.")
                    : String(localized: "Imported \(count) quick commands from \(target.name).")
            } catch {
                importStatus = (error as? FerryError)?.message ?? error.localizedDescription
            }
        }
    }
}

private struct QuickCommandEditor: View {
    @EnvironmentObject private var store: QuickCommandStore
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State var row: QuickCommand

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Short command, such as cc", text: $row.name)
                        .font(.body.monospaced())
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    Picker("Host", selection: $row.host) {
                        Text("Any host").tag(QuickCommandStore.anyHost)
                        ForEach(hostNames, id: \.self) { Text($0).tag($0) }
                    }
                }
                Section("Full command") {
                    TextEditor(text: $row.command)
                        .font(.callout.monospaced())
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .frame(minHeight: 120)
                }
            }
            .navigationTitle("Quick command")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        row.name = row.name.trimmingCharacters(in: .whitespaces)
                        store.save(row)
                        dismiss()
                    }
                    .disabled(row.name.trimmingCharacters(in: .whitespaces).contains(" ")
                        || row.name.trimmingCharacters(in: .whitespaces).isEmpty
                        || row.command.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
    }

    /// The hosts to pick from, and the row's own host if it is none of them.
    private var hostNames: [String] {
        var names = (model.targets.devices + model.targets.manual).map(\.name)
        if row.host != QuickCommandStore.anyHost && !names.contains(row.host) {
            names.insert(row.host, at: 0)
        }
        return names
    }
}
