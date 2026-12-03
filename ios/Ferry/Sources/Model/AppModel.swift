import Foundation
import SwiftUI

/// The app's state: this device's key, the account and its devices, hosts added by hand, and
/// one SSH connection per host in use.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var publicKey = ""
    @Published private(set) var keyError: String?
    @Published private(set) var accountEmail: String?
    @Published private(set) var devices: [Device] = []
    @Published private(set) var devicesError: String?
    @Published private(set) var loadingDevices = false
    @Published private(set) var savedHosts: [SavedHost] = []
    /// A host and session to open at launch (debug test runs, see `TestHooks`).
    @Published var autoOpen: (target: HostTarget, session: String?)?

    let store = HostStore()
    let supabase = Supabase()
    private var privateKey = ""
    /// Hosts connected to, with the address that worked.
    private var connections: [String: (address: String, host: FerryHost)] = [:]

    private static let keyAccount = "device-key"

    init() {
        savedHosts = store.savedHosts
        #if DEBUG
        if let key = TestHooks.privateKey {
            Keychain.write(Self.keyAccount, key)
        }
        if let host = TestHooks.host {
            if let existing = savedHosts.first(where: { $0.name == host.name }) {
                savedHosts.removeAll { $0.id == existing.id }
            }
            savedHosts.append(host)
            store.savedHosts = savedHosts
            autoOpen = (HostTarget(saved: host), TestHooks.session)
        }
        #endif
        loadKey()
        #if DEBUG
        if TestHooks.environment["FERRY_TEST_PRINT_KEY"] != nil {
            print("FERRY_PUBLIC_KEY \(publicKey)")
        }
        #endif
        Task {
            accountEmail = await supabase.email
            if accountEmail != nil { await refreshDevices() }
        }
    }

    // MARK: Device key

    private func loadKey() {
        do {
            if let saved = Keychain.read(Self.keyAccount) {
                privateKey = saved
                publicKey = try publicKeyOf(privateOpenssh: saved)
            } else {
                try makeKey()
            }
        } catch {
            keyError = error.localizedDescription
        }
    }

    private func makeKey() throws {
        let name = UIDevice.current.name.replacingOccurrences(of: " ", with: "-")
        let pair = try generateKey(comment: "ferry-ios-\(name)")
        guard Keychain.write(Self.keyAccount, pair.privateOpenssh) else {
            throw Supabase.Failure.server("Could not save the key in the keychain")
        }
        privateKey = pair.privateOpenssh
        publicKey = pair.publicOpenssh
        connections.removeAll()
    }

    func regenerateKey() {
        do {
            try makeKey()
            keyError = nil
        } catch {
            keyError = error.localizedDescription
        }
    }

    /// The command that lets this device's key in, to run on the host.
    var authorizeCommand: String {
        "mkdir -p ~/.ssh && chmod 700 ~/.ssh && echo '\(publicKey)' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys"
    }

    // MARK: Account

    func signIn(email: String, password: String) async throws {
        try await supabase.signIn(email: email, password: password)
        accountEmail = await supabase.email
        await refreshDevices()
    }

    func signOut() async {
        await supabase.signOut()
        accountEmail = nil
        devices = []
    }

    func refreshDevices() async {
        guard accountEmail != nil else { return }
        loadingDevices = true
        defer { loadingDevices = false }
        do {
            devices = try await supabase.devices()
            devicesError = nil
        } catch {
            devicesError = error.localizedDescription
            if case Supabase.Failure.signedOut = error { accountEmail = nil }
            accountEmail = await supabase.email
        }
    }

    // MARK: Hosts

    var targets: (devices: [HostTarget], manual: [HostTarget]) {
        (
            devices.filter { !$0.addresses.isEmpty }.map(HostTarget.init(device:)),
            savedHosts.map(HostTarget.init(saved:))
        )
    }

    func addHost(_ host: SavedHost) {
        savedHosts.append(host)
        store.savedHosts = savedHosts
    }

    func removeHosts(at offsets: IndexSet) {
        for index in offsets {
            connections[HostTarget(saved: savedHosts[index]).id] = nil
        }
        savedHosts.remove(atOffsets: offsets)
        store.savedHosts = savedHosts
    }

    /// Forgets the host key remembered for `target`, to accept the one it presents now.
    func trustNewHostKey(for target: HostTarget) {
        store.setHostKey(nil, for: target)
        connections[target.id] = nil
    }

    /// The connection to `target`, and what its check found. Tries the target's addresses in
    /// turn, the one that worked last first. Blocks in the background.
    func connect(_ target: HostTarget) async throws -> (FerryHost, HostStatus, String) {
        if let existing = connections[target.id] {
            let host = existing.host
            if let status = try? await Task.detached(operation: { try host.check() }).value {
                return (host, status, existing.address)
            }
            connections[target.id] = nil
        }
        var addresses = target.addresses
        if let last = store.lastAddress(for: target), let index = addresses.firstIndex(of: last) {
            addresses.remove(at: index)
            addresses.insert(last, at: 0)
        }
        var firstError: Error?
        for address in addresses {
            let config = HostConfig(
                host: address,
                port: target.port,
                user: target.user,
                privateKey: privateKey,
                expectedHostKey: store.hostKey(for: target)
            )
            do {
                let host = try FerryHost(config: config)
                let status = try await Task.detached(operation: { try host.check() }).value
                if store.hostKey(for: target) == nil, let key = host.hostKey() {
                    store.setHostKey(key, for: target)
                }
                store.setLastAddress(address, for: target)
                connections[target.id] = (address, host)
                return (host, status, address)
            } catch let error as FerryError {
                switch error {
                // The host was reached: other addresses would answer the same.
                case .AuthFailed, .HostKeyChanged, .WorkerMissing:
                    throw error
                case .Failed:
                    if firstError == nil { firstError = error }
                }
            } catch {
                if firstError == nil { firstError = error }
            }
        }
        throw firstError ?? FerryError.Failed(message: String(localized: "The host has no address."))
    }

    /// The connection made by the last successful `connect`.
    func connection(for target: HostTarget) -> FerryHost? {
        connections[target.id]?.host
    }
}

extension FerryError {
    var message: String {
        switch self {
        case .AuthFailed(let message), .HostKeyChanged(let message), .WorkerMissing(let message),
             .Failed(let message):
            return message
        }
    }
}
