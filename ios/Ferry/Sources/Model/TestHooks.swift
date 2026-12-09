#if DEBUG
import Foundation

/// Debug builds only: lets a test run (`simctl launch` with `SIMCTL_CHILD_` variables) use a
/// given key, add a host and open a session on it without tapping through the app.
///
/// - `FERRY_TEST_KEY_B64`: an OpenSSH private key, base64.
/// - `FERRY_TEST_HOST`: `user@host:port`, added as the host "test".
/// - `FERRY_TEST_EXTRA_ADDRESSES`: comma-separated addresses tried before the test host's own
///   (to try connecting when the first addresses do not answer).
/// - `FERRY_TEST_SESSION`: a session to open on it right away.
/// - `FERRY_TEST_ACCOUNT`: `email access-token refresh-token`, signed in at launch.
/// - `FERRY_TEST_SHARE`: share the session opened with `FERRY_TEST_SESSION` once attached;
///   the link is printed as `FERRY_SHARE_LINK <link>`.
/// - `FERRY_TEST_SHOW_SHARE`: open the share sheet once sharing.
/// - `FERRY_TEST_WATCH`: a shared session's id or link, opened at launch.
enum TestHooks {
    static var environment: [String: String] { ProcessInfo.processInfo.environment }

    static var privateKey: String? {
        environment["FERRY_TEST_KEY_B64"]
            .flatMap { Data(base64Encoded: $0) }
            .map { String(decoding: $0, as: UTF8.self) }
    }

    static var host: SavedHost? {
        guard let spec = environment["FERRY_TEST_HOST"],
              let at = spec.firstIndex(of: "@")
        else { return nil }
        let user = String(spec[..<at])
        let rest = spec[spec.index(after: at)...]
        let parts = rest.split(separator: ":")
        let port = parts.count > 1 ? UInt16(parts[1]) ?? 22 : 22
        return SavedHost(name: "test", host: String(parts[0]), port: port, user: user)
    }

    static var session: String? { environment["FERRY_TEST_SESSION"] }

    static var extraAddresses: [String] {
        (environment["FERRY_TEST_EXTRA_ADDRESSES"] ?? "")
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
    }

    static var account: (email: String, access: String, refresh: String)? {
        guard let parts = environment["FERRY_TEST_ACCOUNT"]?.split(separator: " "), parts.count == 3 else {
            return nil
        }
        return (String(parts[0]), String(parts[1]), String(parts[2]))
    }

    static var share: Bool { environment["FERRY_TEST_SHARE"] != nil }

    static var watch: String? { environment["FERRY_TEST_WATCH"] }

    /// The test's watch is opened once.
    @MainActor static var watchOpened = false
}
#endif
