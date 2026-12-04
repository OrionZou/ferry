import SwiftUI

/// How a host is reached: for one of the account's devices, which of its addresses to use (or
/// another one), the port and the login; for a host added by hand, all of it.
struct ConnectionSettingsView: View {
    let target: HostTarget
    let saved: () -> Void
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss

    private enum AddressChoice: Hashable {
        case automatic
        case reported(String)
        case custom
    }

    @State private var choice = AddressChoice.automatic
    @State private var customAddress = ""
    @State private var port = ""
    @State private var user = ""
    @State private var name = ""

    var body: some View {
        NavigationStack {
            Form {
                if target.source == .manual {
                    Section {
                        TextField("Name (optional)", text: $name)
                        TextField("Host or IP address", text: $customAddress)
                            .keyboardType(.URL)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    }
                } else {
                    Section {
                        Picker("Address", selection: $choice) {
                            Text("Automatic (Tailscale first)").tag(AddressChoice.automatic)
                            ForEach(target.reportedAddresses, id: \.self) { address in
                                HStack {
                                    Text(address).font(.body.monospaced())
                                    Text(AddressKind(address).label).foregroundStyle(.secondary)
                                }
                                .tag(AddressChoice.reported(address))
                            }
                            Text("Other…").tag(AddressChoice.custom)
                        }
                        .pickerStyle(.inline)
                        .labelsHidden()
                        if choice == .custom {
                            TextField("Host or IP address", text: $customAddress)
                                .keyboardType(.URL)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                        }
                    } header: {
                        Text("Address")
                    } footer: {
                        Text("Automatic tries the Tailscale address first, then the LAN and public ones. A chosen address is tried first; the others still follow if it does not answer.")
                    }
                }
                Section("Login") {
                    LabeledContent("Port") {
                        TextField("22", text: $port)
                            .keyboardType(.numberPad)
                            .multilineTextAlignment(.trailing)
                    }
                    LabeledContent("User") {
                        TextField(defaultUser, text: $user)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .multilineTextAlignment(.trailing)
                    }
                }
                if target.source == .device {
                    Section {
                        Button("Reset to what the device reports", role: .destructive) {
                            model.saveConnectionSettings(nil, for: target)
                            saved()
                            dismiss()
                        }
                    }
                }
            }
            .navigationTitle("Connection")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save", action: save).disabled(!isValid)
                }
            }
            .onAppear(perform: load)
        }
    }

    private var defaultUser: String {
        if let device = model.device(for: target) { return device.username }
        return target.user
    }

    private var isValid: Bool {
        if !port.isEmpty && UInt16(port) == nil { return false }
        if target.source == .manual {
            return !customAddress.trimmingCharacters(in: .whitespaces).isEmpty
                && !(user.isEmpty && target.user.isEmpty)
        }
        return choice != .custom || !customAddress.trimmingCharacters(in: .whitespaces).isEmpty
    }

    private func load() {
        if target.source == .manual, let host = model.savedHost(for: target) {
            name = host.name
            customAddress = host.host
            port = String(host.port)
            user = host.user
            return
        }
        let settings = model.store.connectionSettings(for: target.id)
        if let address = settings?.address {
            if target.reportedAddresses.contains(address) {
                choice = .reported(address)
            } else {
                choice = .custom
                customAddress = address
            }
        }
        port = settings?.port.map(String.init) ?? ""
        user = settings?.user ?? ""
    }

    private func save() {
        let trimmedUser = user.trimmingCharacters(in: .whitespaces)
        if target.source == .manual, var host = model.savedHost(for: target) {
            host.name = name.trimmingCharacters(in: .whitespaces)
            host.host = customAddress.trimmingCharacters(in: .whitespaces)
            host.port = UInt16(port) ?? 22
            if !trimmedUser.isEmpty { host.user = trimmedUser }
            model.updateHost(host)
        } else {
            var settings = ConnectionSettings()
            switch choice {
            case .automatic: settings.address = nil
            case .reported(let address): settings.address = address
            case .custom: settings.address = customAddress.trimmingCharacters(in: .whitespaces)
            }
            settings.port = UInt16(port)
            settings.user = trimmedUser.isEmpty ? nil : trimmedUser
            model.saveConnectionSettings(settings, for: target)
        }
        saved()
        dismiss()
    }
}
