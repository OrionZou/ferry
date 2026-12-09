import Foundation
import SwiftUI

/// A host added by hand.
struct SavedHost: Codable, Identifiable, Hashable {
    var id = UUID()
    var name: String
    var host: String
    var port: UInt16 = 22
    var user: String
}

/// A Ferry installation of the account, from Supabase's `devices` table.
struct Device: Codable, Identifiable, Hashable {
    var id: String
    var name: String
    var os: String
    var username: String
    var sshPort: Int
    var sshListening: Bool
    var addresses: [String]
    var appVersion: String
    var lastSeen: String

    enum CodingKeys: String, CodingKey {
        case id, name, os, username, addresses
        case sshPort = "ssh_port"
        case sshListening = "ssh_listening"
        case appVersion = "app_version"
        case lastSeen = "last_seen"
    }

    var lastSeenDate: Date? {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = formatter.date(from: lastSeen) { return date }
        formatter.formatOptions = [.withInternetDateTime]
        return formatter.date(from: lastSeen)
    }

    /// Reported within the last 15 minutes (installations report every few minutes).
    var isRecent: Bool {
        guard let date = lastSeenDate else { return false }
        return Date().timeIntervalSince(date) < 15 * 60
    }
}

/// Something to connect to: a device of the account or a host added by hand.
struct HostTarget: Identifiable, Hashable {
    enum Source: Hashable { case device, manual }

    /// Stable across launches: the device's id or the saved host's.
    var id: String
    var name: String
    var subtitle: String
    /// Tried in this order (the device reports LAN addresses first, then Tailscale and
    /// public ones).
    var addresses: [String]
    var port: UInt16
    var user: String
    var source: Source
    /// For a device, the addresses it reported, best first.
    var reportedAddresses: [String] = []

    /// The addresses a device reported, Tailscale ones first (they work from anywhere), then
    /// LAN and public ones; `settings` can pick one or another.
    init(device: Device, settings: ConnectionSettings? = nil) {
        id = "device:\(device.id)"
        name = device.name
        let reported = device.addresses.map { address in
            // An IPv6 address with a zone, such as fe80::1%en0, is of no use from here.
            address.split(separator: "%").first.map(String.init) ?? address
        }
        reportedAddresses = AddressKind.sorted(reported)
        addresses = reportedAddresses
        if let address = settings?.address?.trimmingCharacters(in: .whitespaces), !address.isEmpty {
            addresses = [address] + addresses.filter { $0 != address }
        }
        port = settings?.port ?? UInt16(clamping: device.sshPort)
        user = settings?.user.flatMap { $0.isEmpty ? nil : $0 } ?? device.username
        subtitle = [user, device.os].filter { !$0.isEmpty }.joined(separator: " · ")
        source = .device
    }

    init(saved: SavedHost) {
        id = "manual:\(saved.id.uuidString)"
        name = saved.name.isEmpty ? saved.host : saved.name
        subtitle = "\(saved.user)@\(saved.host)\(saved.port == 22 ? "" : ":\(saved.port)")"
        addresses = [saved.host]
        #if DEBUG
        if saved.name == "test" { addresses = TestHooks.extraAddresses + addresses }
        #endif
        port = saved.port
        user = saved.user
        source = .manual
    }
}

/// A session opened lately, for the home screen's "Recent sessions".
struct RecentSession: Codable, Identifiable, Hashable {
    var id: String { "\(targetID)/\(session)" }
    var targetID: String
    var targetName: String
    var session: String
    var lastOpened: Date
    /// The last lines it showed when last looked at.
    var preview: [String] = []
    var busy = false
    var exited = false
}

/// What the app remembers about hosts, in UserDefaults: hosts added by hand, the host keys to
/// expect, pairings, the address that worked last, and recent sessions.
struct HostStore {
    private let defaults = UserDefaults.standard

    var savedHosts: [SavedHost] {
        get { decode([SavedHost].self, "savedHosts") ?? [] }
        nonmutating set { encode(newValue, "savedHosts") }
    }

    /// The host key fingerprints the host must present: from pairing, or the first seen.
    func hostKeys(for target: HostTarget) -> [String] {
        if let keys = (defaults.dictionary(forKey: "hostKeyLists") as? [String: [String]])?[target.id] {
            return keys
        }
        // Before pairing existed one key was kept.
        if let key = (defaults.dictionary(forKey: "hostKeys") as? [String: String])?[target.id] {
            return [key]
        }
        return []
    }

    func setHostKeys(_ keys: [String], for target: HostTarget) {
        var all = (defaults.dictionary(forKey: "hostKeyLists") as? [String: [String]]) ?? [:]
        all[target.id] = keys.isEmpty ? nil : keys
        defaults.set(all, forKey: "hostKeyLists")
        var old = (defaults.dictionary(forKey: "hostKeys") as? [String: String]) ?? [:]
        old[target.id] = nil
        defaults.set(old, forKey: "hostKeys")
    }

    /// The pairing that let this device in, when it came from one.
    func pairing(for target: HostTarget) -> Pairing? {
        decode([String: Pairing].self, "pairings")?[target.id]
    }

    func setPairing(_ pairing: Pairing?, for target: HostTarget) {
        var all = decode([String: Pairing].self, "pairings") ?? [:]
        all[target.id] = pairing
        encode(all, "pairings")
    }

    /// Hosts that let this device's current key in.
    func isPaired(_ target: HostTarget) -> Bool {
        (defaults.array(forKey: "pairedTargets") as? [String] ?? []).contains(target.id)
    }

    func setPaired(_ paired: Bool, _ target: HostTarget) {
        var ids = Set(defaults.array(forKey: "pairedTargets") as? [String] ?? [])
        if paired { ids.insert(target.id) } else { ids.remove(target.id) }
        defaults.set(Array(ids), forKey: "pairedTargets")
    }

    func forgetPairings() {
        defaults.removeObject(forKey: "pairedTargets")
        defaults.removeObject(forKey: "pairings")
    }

    func connectionSettings(for targetID: String) -> ConnectionSettings? {
        decode([String: ConnectionSettings].self, "connectionSettings")?[targetID]
    }

    func setConnectionSettings(_ settings: ConnectionSettings?, for targetID: String) {
        var all = decode([String: ConnectionSettings].self, "connectionSettings") ?? [:]
        all[targetID] = (settings?.isEmpty ?? true) ? nil : settings
        encode(all, "connectionSettings")
    }

    func lastAddress(for target: HostTarget) -> String? {
        (defaults.dictionary(forKey: "lastAddresses") as? [String: String])?[target.id]
    }

    func setLastAddress(_ address: String, for target: HostTarget) {
        var addresses = (defaults.dictionary(forKey: "lastAddresses") as? [String: String]) ?? [:]
        addresses[target.id] = address
        defaults.set(addresses, forKey: "lastAddresses")
    }

    var recentSessions: [RecentSession] {
        get { decode([RecentSession].self, "recentSessions") ?? [] }
        nonmutating set { encode(Array(newValue.sorted { $0.lastOpened > $1.lastOpened }.prefix(12)), "recentSessions") }
    }

    private func decode<T: Decodable>(_ type: T.Type, _ key: String) -> T? {
        defaults.data(forKey: key).flatMap { try? JSONDecoder().decode(type, from: $0) }
    }

    private func encode<T: Encodable>(_ value: T, _ key: String) {
        defaults.set(try? JSONEncoder().encode(value), forKey: key)
    }
}

/// A pairing request answered by one of the account's computers.
struct Pairing: Codable, Hashable {
    var id: String
    var username: String
}

/// How a device is reached, when the user changed it from what the device reported.
struct ConnectionSettings: Codable, Hashable {
    /// The address to try first; nil tries the reported ones, Tailscale first.
    var address: String?
    var port: UInt16?
    var user: String?

    var isEmpty: Bool { address == nil && port == nil && (user ?? "").isEmpty }
}

/// The kind of network an address belongs to.
enum AddressKind: Int, Comparable {
    case tailscale, lan, other

    static func < (left: Self, right: Self) -> Bool { left.rawValue < right.rawValue }

    init(_ address: String) {
        let lower = address.lowercased()
        let octets = address.split(separator: ".").compactMap { Int($0) }
        if octets.count == 4 {
            let (a, b) = (octets[0], octets[1])
            if a == 100 && (64..<128).contains(b) {
                self = .tailscale
            } else if a == 10 || (a == 172 && (16..<32).contains(b)) || (a == 192 && b == 168) {
                self = .lan
            } else {
                self = .other
            }
        } else if lower.hasPrefix("fd7a:115c:") {
            self = .tailscale
        } else if lower.hasPrefix("fd") || lower.hasPrefix("fc") {
            self = .lan
        } else {
            self = .other
        }
    }

    /// Tailscale first, then LAN, then the rest, each kind in the order given.
    static func sorted(_ addresses: [String]) -> [String] {
        addresses.enumerated()
            .sorted { left, right in
                let (a, b) = (AddressKind(left.element), AddressKind(right.element))
                return a == b ? left.offset < right.offset : a < b
            }
            .map(\.element)
    }

    var label: LocalizedStringKey {
        switch self {
        case .tailscale: return "Tailscale"
        case .lan: return "LAN"
        case .other: return "Public"
        }
    }
}
