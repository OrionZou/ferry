#if DEBUG
import Foundation

/// Debug builds only: lets a test run (`simctl launch` with `SIMCTL_CHILD_` variables) use a
/// given key, add a host and open a session on it without tapping through the app.
///
/// - `FERRY_TEST_KEY_B64`: an OpenSSH private key, base64.
/// - `FERRY_TEST_HOST`: `user@host:port`, added as the host "test".
/// - `FERRY_TEST_SESSION`: a session to open on it right away.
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
}
#endif
