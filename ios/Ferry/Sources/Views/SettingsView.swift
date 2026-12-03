import SwiftUI

struct SettingsView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var confirmingNewKey = false

    var body: some View {
        NavigationStack {
            Form {
                Section("Account") {
                    if let email = model.accountEmail {
                        LabeledContent("Signed in as", value: email)
                        Button("Sign out", role: .destructive) {
                            Task { await model.signOut() }
                        }
                    } else {
                        SignInForm()
                    }
                }

                Section {
                    DeviceKeyView()
                    Button("Make a new key", role: .destructive) {
                        confirmingNewKey = true
                    }
                } header: {
                    Text("This device's key")
                } footer: {
                    Text("Hosts let this iPhone in once its public key is in ~/.ssh/authorized_keys. The private key never leaves the device.")
                }

                Section {
                    NavigationLink {
                        QuickCommandsView()
                    } label: {
                        Label("Quick commands", systemImage: "bolt")
                    }
                }

                Section("About") {
                    LabeledContent("Version", value: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "")
                }
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .confirmationDialog(
                "Hosts that let the current key in will no longer let this iPhone in.",
                isPresented: $confirmingNewKey,
                titleVisibility: .visible
            ) {
                Button("Make a new key", role: .destructive) { model.regenerateKey() }
            }
        }
    }
}

/// This device's public key, with buttons to copy it or the command that installs it.
struct DeviceKeyView: View {
    @EnvironmentObject private var model: AppModel
    @State private var copied: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let error = model.keyError {
                Text(error).foregroundStyle(Theme.linkDown)
            }
            Text(model.publicKey)
                .font(.system(.caption, design: .monospaced))
                .textSelection(.enabled)
                .lineLimit(4)
            HStack {
                Button {
                    UIPasteboard.general.string = model.publicKey
                    copied = "key"
                } label: {
                    Label(copied == "key" ? "Copied" : "Copy key", systemImage: "doc.on.doc")
                }
                .buttonStyle(.bordered)
                Button {
                    UIPasteboard.general.string = model.authorizeCommand
                    copied = "command"
                } label: {
                    Label(copied == "command" ? "Copied" : "Copy install command", systemImage: "terminal")
                }
                .buttonStyle(.bordered)
            }
            .font(.footnote)
        }
        .padding(.vertical, 4)
    }
}

private struct SignInForm: View {
    @EnvironmentObject private var model: AppModel
    @State private var email = ""
    @State private var password = ""
    @State private var working = false
    @State private var error: String?

    var body: some View {
        TextField("Email", text: $email)
            .keyboardType(.emailAddress)
            .textContentType(.username)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
        SecureField("Password", text: $password)
            .textContentType(.password)
        if let error {
            Text(error).foregroundStyle(Theme.linkDown).font(.footnote)
        }
        Button {
            working = true
            error = nil
            Task {
                do {
                    try await model.signIn(
                        email: email.trimmingCharacters(in: .whitespaces),
                        password: password
                    )
                } catch {
                    self.error = error.localizedDescription
                }
                working = false
            }
        } label: {
            if working { ProgressView() } else { Text("Sign in") }
        }
        .disabled(working || email.isEmpty || password.isEmpty)
    }
}
