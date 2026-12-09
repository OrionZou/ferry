import Foundation

/// Ferry's quick commands on the iPhone: typing (or tapping) a short command on a host runs a
/// longer one there. Rows are like the desktop's `quick_commands.toml`: `host` is a host's
/// name in this app (or the name the host reports), or `*` for every host without a row of its
/// own. Commands can hold secrets (tokens in environment variables), so they live in the
/// keychain. When an account is signed in they are synced with the account's, which the
/// account's computers running Ferry share (see `sync`).
struct QuickCommand: Codable, Identifiable, Hashable {
    var id = UUID()
    var name: String
    var host: String
    var command: String
}

@MainActor
final class QuickCommandStore: ObservableObject {
    static let anyHost = "*"
    private static let keychainAccount = "quick-commands"
    /// The account's rows at the last sync, and which account they are of.
    private static let syncedKeychainAccount = "quick-commands-synced"

    @Published private(set) var rows: [QuickCommand] = []
    /// Why the last sync with the account failed, if it did.
    @Published private(set) var syncError: String?

    private weak var model: AppModel?
    private var syncing = false
    private var syncAgain = false
    private var pendingSync: Task<Void, Never>?

    init() {
        if let json = Keychain.read(Self.keychainAccount),
           let saved = try? JSONDecoder().decode([QuickCommand].self, from: Data(json.utf8))
        {
            rows = saved
        }
    }

    func save(_ row: QuickCommand) {
        if let index = rows.firstIndex(where: { $0.id == row.id }) {
            rows[index] = row
        } else {
            rows.append(row)
        }
        persist()
    }

    func remove(at offsets: IndexSet) {
        rows.remove(atOffsets: offsets)
        persist()
    }

    /// Adds rows read from a computer's Ferry, where `Host` means that computer (`hostName`
    /// here). A row with the same command name and host is replaced. Returns how many rows came.
    @discardableResult
    func importRows(_ imported: [QuickCommandRow], hostName: String) -> Int {
        var count = 0
        for row in imported {
            let name = row.name.trimmingCharacters(in: .whitespaces)
            let command = row.command.trimmingCharacters(in: .whitespaces)
            guard !name.isEmpty, !command.isEmpty else { continue }
            var host = row.host.trimmingCharacters(in: .whitespaces)
            if host.caseInsensitiveCompare("Host") == .orderedSame { host = hostName }
            if let index = rows.firstIndex(where: {
                $0.name == name && Self.sameHost($0.host, host)
            }) {
                rows[index].command = command
            } else {
                rows.append(QuickCommand(name: name, host: host, command: command))
            }
            count += 1
        }
        persist()
        return count
    }

    /// The commands for a session on `target`, whose shell reports `hostname`: the host's own
    /// rows, then `*` rows for names it has none for.
    func commands(for target: HostTarget, hostname: String?) -> [QuickCommand] {
        let own = rows.filter { $0.host != Self.anyHost && Self.matches($0.host, target, hostname) }
        let any = rows.filter { row in
            row.host == Self.anyHost && !own.contains { $0.name == row.name }
        }
        return (own + any).sorted { $0.name < $1.name }
    }

    /// The full command for `input` if its first word is a quick command here; the arguments
    /// after it are kept.
    func expand(_ input: String, target: HostTarget, hostname: String?) -> String? {
        let trimmed = input.drop { $0.isWhitespace }
        let name = trimmed.prefix { !$0.isWhitespace }
        guard !name.isEmpty,
              let row = commands(for: target, hostname: hostname).first(where: { $0.name == name })
        else { return nil }
        let arguments = trimmed.dropFirst(name.count)
        return row.command.trimmingCharacters(in: .whitespaces)
            + String(arguments).replacingOccurrences(of: "\\s+$", with: "", options: .regularExpression)
    }

    private static func matches(_ host: String, _ target: HostTarget, _ hostname: String?) -> Bool {
        sameHost(host, target.name) || hostname.map { sameHost(host, $0) } == true
    }

    /// Host names compared without case and without a `.local` suffix, as the desktop does.
    static func sameHost(_ a: String, _ b: String) -> Bool {
        func strip(_ name: String) -> String {
            var name = name.trimmingCharacters(in: .whitespaces).lowercased()
            if name.hasSuffix(".local") { name.removeLast(6) }
            return name
        }
        return !strip(a).isEmpty && strip(a) == strip(b)
    }

    private func persist() {
        if let data = try? JSONEncoder().encode(rows) {
            Keychain.write(Self.keychainAccount, String(decoding: data, as: UTF8.self))
        }
        scheduleSync()
    }

    // MARK: Syncing with the account

    private struct SyncedState: Codable {
        struct Row: Codable {
            var name: String
            var host: String
            var command: String
        }
        var userID: String
        var rows: [Row]
    }

    /// Syncs through `model`'s account from now on, starting now.
    func attach(_ model: AppModel) {
        self.model = model
        sync()
    }

    /// Syncs shortly after a change, so that a burst of changes makes one sync.
    private func scheduleSync() {
        pendingSync?.cancel()
        pendingSync = Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard !Task.isCancelled else { return }
            self?.sync()
        }
    }

    /// Merges the rows with the account's (the same three-way merge as the desktop): changes
    /// made on either side since the last sync are kept, removals included.
    func sync() {
        guard let model else { return }
        if syncing {
            syncAgain = true
            return
        }
        syncing = true
        syncAgain = false
        let snapshot = rows
        Task { [self] in
            defer {
                syncing = false
                if syncAgain { sync() }
            }
            guard await model.supabase.email != nil else { return }
            do {
                let account = try await model.supabase.shareAccount()
                let base = Self.readSynced(userID: account.userId)
                let local = snapshot.map {
                    QuickCommandRow(name: $0.name, host: $0.host, command: $0.command)
                }
                let link = model.accountLink
                let synced = try await Task.detached {
                    try syncQuickCommands(account: account, link: link, base: base, local: local)
                }.value
                syncError = nil
                // Rows changed meanwhile are merged next time; the account's state is not noted,
                // so that this sync's changes are not taken for removals.
                guard rows == snapshot else {
                    syncAgain = true
                    return
                }
                Self.writeSynced(userID: account.userId, rows: synced.account)
                let merged = synced.rows.map { row in
                    var kept = QuickCommand(name: row.name, host: row.host, command: row.command)
                    if let old = snapshot.first(where: {
                        $0.name == row.name && Self.sameHost($0.host, row.host)
                    }) {
                        kept.id = old.id
                    }
                    return kept
                }
                if merged != rows {
                    rows = merged
                    if let data = try? JSONEncoder().encode(rows) {
                        Keychain.write(Self.keychainAccount, String(decoding: data, as: UTF8.self))
                    }
                }
            } catch Supabase.Failure.signedOut {
                return
            } catch {
                syncError = (error as? FerryError)?.message ?? error.localizedDescription
            }
        }
    }

    private static func readSynced(userID: String) -> [QuickCommandRow] {
        guard let json = Keychain.read(syncedKeychainAccount),
              let state = try? JSONDecoder().decode(SyncedState.self, from: Data(json.utf8)),
              state.userID == userID
        else { return [] }
        return state.rows.map { QuickCommandRow(name: $0.name, host: $0.host, command: $0.command) }
    }

    private static func writeSynced(userID: String, rows: [QuickCommandRow]) {
        let state = SyncedState(
            userID: userID,
            rows: rows.map { .init(name: $0.name, host: $0.host, command: $0.command) }
        )
        if let data = try? JSONEncoder().encode(state) {
            Keychain.write(syncedKeychainAccount, String(decoding: data, as: UTF8.self))
        }
    }
}
