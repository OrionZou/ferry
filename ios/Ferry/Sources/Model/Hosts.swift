import Foundation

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

    init(device: Device) {
        id = "device:\(device.id)"
        name = device.name
        subtitle = [device.username, device.os].filter { !$0.isEmpty }.joined(separator: " · ")
        addresses = device.addresses.map { address in
            // An IPv6 address with a zone, such as fe80::1%en0, is of no use from here.
            address.split(separator: "%").first.map(String.init) ?? address
        }
        port = UInt16(clamping: device.sshPort)
        user = device.username
        source = .device
    }

    init(saved: SavedHost) {
        id = "manual:\(saved.id.uuidString)"
        name = saved.name.isEmpty ? saved.host : saved.name
        subtitle = "\(saved.user)@\(saved.host)\(saved.port == 22 ? "" : ":\(saved.port)")"
        addresses = [saved.host]
        port = saved.port
        user = saved.user
        source = .manual
    }
}

/// Hosts added by hand, the host keys seen, and the address that worked last, in
/// UserDefaults.
struct HostStore {
    private let defaults = UserDefaults.standard

    var savedHosts: [SavedHost] {
        get {
            guard let data = defaults.data(forKey: "savedHosts"),
                  let hosts = try? JSONDecoder().decode([SavedHost].self, from: data)
            else { return [] }
            return hosts
        }
        nonmutating set {
            defaults.set(try? JSONEncoder().encode(newValue), forKey: "savedHosts")
        }
    }

    func hostKey(for target: HostTarget) -> String? {
        (defaults.dictionary(forKey: "hostKeys") as? [String: String])?[target.id]
    }

    func setHostKey(_ key: String?, for target: HostTarget) {
        var keys = (defaults.dictionary(forKey: "hostKeys") as? [String: String]) ?? [:]
        keys[target.id] = key
        defaults.set(keys, forKey: "hostKeys")
    }

    func lastAddress(for target: HostTarget) -> String? {
        (defaults.dictionary(forKey: "lastAddresses") as? [String: String])?[target.id]
    }

    func setLastAddress(_ address: String, for target: HostTarget) {
        var addresses = (defaults.dictionary(forKey: "lastAddresses") as? [String: String]) ?? [:]
        addresses[target.id] = address
        defaults.set(addresses, forKey: "lastAddresses")
    }
}
