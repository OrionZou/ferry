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
    @Published private(set) var recentSessions: [RecentSession] = []
    /// How many sessions each host had when last checked, by target id.
    @Published private(set) var sessionCounts: [String: Int] = [:]
    /// When this phone last reached each host, by target id.
    @Published private(set) var lastReached: [String: Date] = [:]
    /// A host and session to open at launch (debug test runs, see `TestHooks`).
    @Published var autoOpen: (target: HostTarget, session: String?)?

    let store = HostStore()
    let supabase = Supabase()
    /// The account, lent to the core for session sharing.
    private(set) lazy var accountLink = AppAccountLink(supabase: supabase)
    private var privateKey = ""
    /// Hosts connected to, with the address that worked.
    private var connections: [String: (address: String, host: FerryHost)] = [:]

    private static let keyAccount = "device-key"

    init() {
        savedHosts = store.savedHosts
        // Previews kept before secrets were masked in them are dropped once.
        if !UserDefaults.standard.bool(forKey: "previewsMasked") {
            store.recentSessions = store.recentSessions.map { item in
                var item = item
                item.preview = []
                return item
            }
            UserDefaults.standard.set(true, forKey: "previewsMasked")
        }
        recentSessions = store.recentSessions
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
        // Hosts let the old key in, not this one.
        store.forgetPairings()
        objectWillChange.send()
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

    /// Signs in with Google or GitHub; throws `CancellationError` if the user backs out.
    func signIn(with provider: Supabase.Provider) async throws {
        try await supabase.signIn(with: provider)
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
            uniqueDevices.filter { !$0.addresses.isEmpty }.map { device in
                HostTarget(device: device, settings: store.connectionSettings(for: "device:\(device.id)"))
            },
            savedHosts.map(HostTarget.init(saved:))
        )
    }

    /// The account's devices, one per computer: an installation that was set up again leaves
    /// an old record with the same name and login, which only the newest one stands for.
    private var uniqueDevices: [Device] {
        var newest: [String: Device] = [:]
        var order: [String] = []
        for device in devices {
            let key = "\(device.name.lowercased())|\(device.username)"
            if let kept = newest[key] {
                if (device.lastSeenDate ?? .distantPast) > (kept.lastSeenDate ?? .distantPast) {
                    newest[key] = device
                }
            } else {
                newest[key] = device
                order.append(key)
            }
        }
        return order.compactMap { newest[$0] }
    }

    /// Whether a host is up: its Ferry reported lately, or this phone reached it lately.
    func isOnline(_ target: HostTarget) -> Bool {
        if let reached = lastReached[target.id], Date().timeIntervalSince(reached) < 5 * 60 {
            return true
        }
        guard let device = device(for: target) else { return false }
        return device.isRecent && device.sshListening
    }

    /// Changes how a device is reached, or a host added by hand.
    func saveConnectionSettings(_ settings: ConnectionSettings?, for target: HostTarget) {
        store.setConnectionSettings(settings, for: target.id)
        connections[target.id] = nil
        objectWillChange.send()
    }

    func updateHost(_ host: SavedHost) {
        guard let index = savedHosts.firstIndex(where: { $0.id == host.id }) else { return }
        savedHosts[index] = host
        store.savedHosts = savedHosts
        connections[HostTarget(saved: host).id] = nil
    }

    func savedHost(for target: HostTarget) -> SavedHost? {
        savedHosts.first { HostTarget(saved: $0).id == target.id }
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
        store.setHostKeys([], for: target)
        connections[target.id] = nil
    }

    /// The connection to `target`, and what its check found. Tries the target's addresses in
    /// turn, the one that worked last first. Blocks in the background.
    func connect(_ target: HostTarget) async throws -> (FerryHost, HostStatus, String) {
        if let existing = connections[target.id] {
            let host = existing.host
            if let status = try? await Task.detached(operation: { try host.check() }).value {
                lastReached[target.id] = Date()
                return (host, status, existing.address)
            }
            connections[target.id] = nil
        }
        var addresses = target.addresses
        // Hosts added by hand try the address that worked last first; devices keep their order
        // (Tailscale first, or the address chosen in their connection settings).
        if target.source == .manual, let last = store.lastAddress(for: target), let index = addresses.firstIndex(of: last) {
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
                expectedHostKeys: store.hostKeys(for: target)
            )
            do {
                let host = try FerryHost(config: config)
                let status = try await Task.detached(operation: { try host.check() }).value
                if store.hostKeys(for: target).isEmpty, let key = host.hostKey() {
                    store.setHostKeys([key], for: target)
                }
                if !store.isPaired(target) {
                    store.setPaired(true, target)
                    objectWillChange.send()
                }
                store.setLastAddress(address, for: target)
                lastReached[target.id] = Date()
                connections[target.id] = (address, host)
                return (host, status, address)
            } catch let error as FerryError {
                switch error {
                // The host was reached: other addresses would answer the same.
                case .AuthFailed:
                    if store.isPaired(target) {
                        store.setPaired(false, target)
                        objectWillChange.send()
                    }
                    throw error
                case .HostKeyChanged, .WorkerMissing, .PasswordRejected:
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

    // MARK: Pairing

    func isPaired(_ target: HostTarget) -> Bool {
        store.isPaired(target)
    }

    /// The device of the account a target stands for.
    func device(for target: HostTarget) -> Device? {
        devices.first { "device:\($0.id)" == target.id }
    }

    /// How this phone is named to the computers it asks.
    var requesterName: String {
        "iPhone (\(UIDevice.current.name))"
    }

    /// Asks the computer to let this phone in. Returns the request's id and the code shown.
    func requestPairing(with target: HostTarget) async throws -> (id: String, code: String) {
        guard let device = device(for: target) else {
            throw Supabase.Failure.server(String(localized: "This computer is not one of the account's devices."))
        }
        let code = String(format: "%04d", Int.random(in: 0...9999))
        let id = try await supabase.requestPairing(
            deviceID: device.id,
            requesterName: requesterName,
            publicKey: publicKey,
            code: code
        )
        return (id, code)
    }

    /// The computer allowed the pairing: its host keys are what to expect from now on.
    func pairingApproved(_ target: HostTarget, id: String, state: Supabase.PairingState) {
        if !state.host_keys.isEmpty {
            store.setHostKeys(state.host_keys, for: target)
        }
        store.setPairing(Pairing(id: id, username: state.username), for: target)
        store.setPaired(true, target)
        connections[target.id] = nil
        objectWillChange.send()
    }

    /// Asks the computer to take this phone's key out, and forgets the host.
    func unpair(_ target: HostTarget) async {
        if let pairing = store.pairing(for: target) {
            try? await supabase.requestUnpair(id: pairing.id)
        }
        store.setPairing(nil, for: target)
        store.setPaired(false, target)
        connections[target.id] = nil
        objectWillChange.send()
    }

    /// Lets this phone's key in on a host without Ferry, logging in once with a password.
    func installKey(on target: HostTarget, password: String) async throws {
        var lastError: Error?
        for address in target.addresses {
            let config = HostConfig(
                host: address,
                port: target.port,
                user: target.user,
                privateKey: privateKey,
                expectedHostKeys: store.hostKeys(for: target)
            )
            do {
                let host = try FerryHost(config: config)
                try await Task.detached { try host.installKeyWithPassword(password: password) }.value
                if store.hostKeys(for: target).isEmpty, let key = host.hostKey() {
                    store.setHostKeys([key], for: target)
                }
                store.setLastAddress(address, for: target)
                connections[target.id] = nil
                return
            } catch let error as FerryError {
                if case .Failed = error { lastError = error; continue }
                throw error
            }
        }
        throw lastError ?? FerryError.Failed(message: String(localized: "The host has no address."))
    }

    // MARK: Recent sessions

    func noteOpened(_ target: HostTarget, session: String) {
        var recent = recentSessions.filter { !($0.targetID == target.id && $0.session == session) }
        let old = recentSessions.first { $0.targetID == target.id && $0.session == session }
        recent.append(RecentSession(
            targetID: target.id,
            targetName: target.name,
            session: session,
            lastOpened: Date(),
            preview: old?.preview ?? [],
            busy: old?.busy ?? false,
            exited: old?.exited ?? false
        ))
        store.recentSessions = recent
        recentSessions = store.recentSessions
    }

    /// Notes what a host's sessions look like now, for the recent sessions shown.
    func noteSessions(_ target: HostTarget, _ sessions: [SessionSummary], previews: [String: [String]]) {
        sessionCounts[target.id] = sessions.filter { !$0.exited }.count
        var changed = false
        let recent = recentSessions.compactMap { item -> RecentSession? in
            guard item.targetID == target.id else { return item }
            guard let summary = sessions.first(where: { $0.name == item.session }) else {
                // Ended and gone from the host.
                changed = true
                return nil
            }
            var item = item
            item.busy = summary.busy
            item.exited = summary.exited
            if let preview = previews[item.session] { item.preview = preview }
            changed = true
            return item
        }
        if changed {
            store.recentSessions = recent
            recentSessions = store.recentSessions
        }
    }

    func removeRecent(_ item: RecentSession) {
        store.recentSessions = recentSessions.filter { $0.id != item.id }
        recentSessions = store.recentSessions
    }

    /// The target a recent session is on, if it is still known.
    func target(id: String) -> HostTarget? {
        (targets.devices + targets.manual).first { $0.id == id }
    }

    /// The last lines of a host's sessions.
    func previews(on host: FerryHost, names: [String]) async -> [String: [String]] {
        let previews = (try? await Task.detached { try host.sessionPreviews(names: names, lineCount: 2) }.value) ?? []
        return Dictionary(previews.map { ($0.name, $0.lines) }, uniquingKeysWith: { first, _ in first })
    }
}

extension FerryError {
    var message: String {
        switch self {
        case .AuthFailed(let message), .HostKeyChanged(let message), .WorkerMissing(let message),
             .PasswordRejected(let message), .Failed(let message):
            return message
        }
    }
}
