import SwiftUI

/// The first screen: the account's devices and the hosts added by hand.
struct HostsView: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var quickCommands: QuickCommandStore
    @State private var showingAdd = false
    @State private var showingSettings = false
    @State private var path: [HostTarget] = []

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if model.accountEmail != nil {
                    Section {
                        if model.targets.devices.isEmpty {
                            Text(model.loadingDevices ? "Loading…" : "No other Ferry installations on this account.")
                                .foregroundStyle(.secondary)
                        }
                        ForEach(model.targets.devices) { target in
                            NavigationLink(value: target) {
                                HostRow(target: target, device: device(for: target))
                            }
                        }
                    } header: {
                        Text("My devices")
                    } footer: {
                        if let error = model.devicesError {
                            Text(error).foregroundStyle(Theme.linkDown)
                        }
                    }
                } else {
                    Section {
                        Button {
                            showingSettings = true
                        } label: {
                            Label("Sign in to see your devices", systemImage: "person.crop.circle")
                        }
                    } footer: {
                        Text("Your computers running Ferry show up here once you sign in with the same account.")
                    }
                }

                Section("Hosts") {
                    ForEach(model.targets.manual) { target in
                        NavigationLink(value: target) {
                            HostRow(target: target, device: nil)
                        }
                    }
                    .onDelete { model.removeHosts(at: $0) }
                    Button {
                        showingAdd = true
                    } label: {
                        Label("Add host", systemImage: "plus")
                    }
                }
            }
            .navigationTitle("Ferry")
            .navigationDestination(for: HostTarget.self) { target in
                SessionsView(target: target)
            }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showingSettings = true
                    } label: {
                        Image(systemName: "gearshape")
                    }
                }
            }
            .refreshable { await model.refreshDevices() }
            .onAppear {
                if let target = model.autoOpen?.target, path.isEmpty {
                    path = [target]
                }
            }
            .sheet(isPresented: $showingAdd) { AddHostView() }
            .sheet(isPresented: $showingSettings) {
                SettingsView()
                    .environmentObject(model)
                    .environmentObject(quickCommands)
            }
        }
    }

    private func device(for target: HostTarget) -> Device? {
        model.devices.first { "device:\($0.id)" == target.id }
    }
}

private struct HostRow: View {
    let target: HostTarget
    let device: Device?

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: icon)
                .font(.title3)
                .frame(width: 28)
                .foregroundStyle(Theme.accent)
            VStack(alignment: .leading, spacing: 2) {
                Text(target.name).font(.body.weight(.medium))
                Text(target.subtitle).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            if let device {
                Circle()
                    .fill(device.isRecent && device.sshListening ? Theme.linkUp : Color.gray.opacity(0.5))
                    .frame(width: 8, height: 8)
            }
        }
        .padding(.vertical, 2)
    }

    private var icon: String {
        let os = (device?.os ?? "").lowercased()
        if os.contains("darwin") || os.contains("mac") { return "laptopcomputer" }
        if os.contains("windows") { return "pc" }
        return target.source == .device ? "desktopcomputer" : "server.rack"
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
                    Text("The host needs Ferry or ferry-remote installed, and this device's key in its authorized_keys (see Settings).")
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
