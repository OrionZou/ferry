import SwiftUI

/// Asks one of the account's computers to let this iPhone in: the computer's Ferry shows the
/// request with the code shown here, and once allowed, the iPhone connects from then on.
struct PairingView: View {
    let target: HostTarget
    let done: (Bool) -> Void
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss

    private enum Phase: Equatable {
        case asking
        case waiting(id: String, code: String)
        case approved
        case failed(String)
    }

    @State private var phase = Phase.asking

    var body: some View {
        NavigationStack {
            VStack(spacing: 24) {
                Spacer()
                Image(systemName: icon)
                    .font(.system(size: 52, weight: .light))
                    .foregroundStyle(Theme.accent)
                    .symbolEffect(.pulse, isActive: isWaiting)
                content
                Spacer()
                Spacer()
            }
            .padding(28)
            .frame(maxWidth: .infinity)
            .navigationTitle("Pair with \(target.name)")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { cancel() }
                }
            }
        }
        .task { await run() }
        .interactiveDismissDisabled(isWaiting)
    }

    @ViewBuilder
    private var content: some View {
        switch phase {
        case .asking:
            ProgressView()
            Text("Sending the request…").foregroundStyle(.secondary)
        case .waiting(_, let code):
            VStack(spacing: 10) {
                Text("Confirm on \(target.name)")
                    .font(.title3.weight(.semibold))
                Text("Ferry on that computer shows this request. Allow it there if it shows the same code.")
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
            }
            Text(code)
                .font(.system(size: 54, weight: .semibold, design: .rounded).monospacedDigit())
                .tracking(10)
                .padding(.vertical, 12)
                .padding(.horizontal, 28)
                .background(Theme.card, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Waiting for the computer…").font(.footnote).foregroundStyle(.secondary)
            }
        case .approved:
            Text("Paired").font(.title3.weight(.semibold))
            Text("This iPhone can now open sessions on \(target.name).")
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
        case .failed(let message):
            Text("Not paired").font(.title3.weight(.semibold))
            Text(message).multilineTextAlignment(.center).foregroundStyle(.secondary)
            Button("Try again") {
                phase = .asking
                Task { await run() }
            }
            .buttonStyle(.borderedProminent)
        }
    }

    private var isWaiting: Bool {
        if case .waiting = phase { return true }
        return false
    }

    private var icon: String {
        switch phase {
        case .approved: return "checkmark.circle"
        case .failed: return "xmark.circle"
        default: return "iphone.and.arrow.forward"
        }
    }

    private func run() async {
        let request: (id: String, code: String)
        do {
            request = try await model.requestPairing(with: target)
        } catch {
            phase = .failed(error.localizedDescription)
            return
        }
        phase = .waiting(id: request.id, code: request.code)
        // The computer checks for requests every few seconds; a request expires in 10 minutes.
        let deadline = Date().addingTimeInterval(10 * 60)
        while Date() < deadline {
            try? await Task.sleep(for: .seconds(2))
            guard case .waiting(let id, _) = phase, id == request.id else { return }
            guard let state = try? await model.supabase.pairingState(id: request.id) else { continue }
            switch state.status {
            case "approved":
                model.pairingApproved(target, id: request.id, state: state)
                phase = .approved
                try? await Task.sleep(for: .seconds(1))
                done(true)
                dismiss()
                return
            case "denied":
                phase = .failed(String(localized: "The computer did not allow it."))
                return
            default:
                continue
            }
        }
        phase = .failed(String(localized: "No answer in 10 minutes. Is Ferry running and signed in on that computer?"))
    }

    private func cancel() {
        if case .waiting(let id, _) = phase {
            Task { try? await model.supabase.cancelPairing(id: id) }
        }
        phase = .failed("")
        done(false)
        dismiss()
    }
}

/// Lets this iPhone in on a host without Ferry by logging in once with the password.
struct PasswordPairingView: View {
    let target: HostTarget
    let done: (Bool) -> Void
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var password = ""
    @State private var working = false
    @State private var error: String?
    @FocusState private var focused: Bool

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    SecureField("Password for \(target.user)", text: $password)
                        .textContentType(.password)
                        .focused($focused)
                        .onSubmit(install)
                } footer: {
                    Text("Used once to add this iPhone's key to ~/.ssh/authorized_keys on \(target.name). The password is not saved.")
                }
                if let error {
                    Section {
                        Text(error).foregroundStyle(Theme.linkDown)
                    }
                }
            }
            .navigationTitle("Let this iPhone in")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") {
                        done(false)
                        dismiss()
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    if working {
                        ProgressView()
                    } else {
                        Button("Continue", action: install).disabled(password.isEmpty)
                    }
                }
            }
            .onAppear { focused = true }
        }
    }

    private func install() {
        guard !password.isEmpty, !working else { return }
        working = true
        error = nil
        Task {
            do {
                try await model.installKey(on: target, password: password)
                password = ""
                done(true)
                dismiss()
            } catch let failure as FerryError {
                if case .PasswordRejected = failure {
                    error = String(localized: "The host did not accept the password.")
                } else {
                    error = failure.message
                }
            } catch {
                self.error = error.localizedDescription
            }
            working = false
        }
    }
}
