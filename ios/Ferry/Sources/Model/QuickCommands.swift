import Foundation

/// Ferry's quick commands on the iPhone: typing (or tapping) a short command on a host runs a
/// longer one there. Rows are like the desktop's `quick_commands.toml`: `host` is a host's
/// name in this app (or the name the host reports), or `*` for every host without a row of its
/// own. Commands can hold secrets (tokens in environment variables), so they live in the
/// keychain.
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

    @Published private(set) var rows: [QuickCommand] = []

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
    }
}
