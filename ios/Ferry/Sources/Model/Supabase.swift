import CryptoKit
import Foundation

/// The Ferry account, on the same Supabase project as the desktop app: email and password
/// sign-in, and the account's devices.
actor Supabase {
    static let projectURL = URL(string: "https://wlfkskwxqdxycbqtrrny.supabase.co")!
    /// The project's publishable key: it only names the project; row level security decides
    /// what a signed-in user may read.
    static let publishableKey = "sb_publishable_UqA4inwRi3hiBkEn9pTorA__bppZgMc"

    struct Tokens: Codable {
        var accessToken: String
        var refreshToken: String
        var expiresAt: Date
        var email: String
    }

    enum Failure: LocalizedError {
        case server(String)
        case signedOut

        var errorDescription: String? {
            switch self {
            case .server(let message): return message
            case .signedOut: return String(localized: "Signed out. Sign in again.")
            }
        }
    }

    private static let keychainAccount = "supabase-session"
    private var tokens: Tokens?

    init() {
        if let json = Keychain.read(Self.keychainAccount),
           let saved = try? JSONDecoder().decode(Tokens.self, from: Data(json.utf8))
        {
            tokens = saved
        }
    }

    var email: String? { tokens?.email }

    func signIn(email: String, password: String) async throws {
        let body = ["email": email, "password": password]
        tokens = try await requestTokens(grant: "password", body: body, email: email)
        save()
    }

    func signOut() {
        tokens = nil
        Keychain.delete(Self.keychainAccount)
    }

    /// The account's devices, most recently seen first.
    func devices() async throws -> [Device] {
        var components = URLComponents(
            url: Self.projectURL.appendingPathComponent("rest/v1/devices"),
            resolvingAgainstBaseURL: false
        )!
        components.queryItems = [
            URLQueryItem(name: "select", value: "*"),
            URLQueryItem(name: "order", value: "last_seen.desc"),
        ]
        var request = URLRequest(url: components.url!)
        request.setValue(Self.publishableKey, forHTTPHeaderField: "apikey")
        request.setValue("Bearer \(try await accessToken())", forHTTPHeaderField: "Authorization")
        let (data, response) = try await URLSession.shared.data(for: request)
        try Self.check(response, data)
        return try JSONDecoder().decode([Device].self, from: data)
    }

    /// Adds a file to the account's clipboard, which the account's computers running Ferry
    /// download and pass on to the hosts they attach to (same storage as the desktop app: an
    /// object `<user id>/<name>` in the `clipboard` bucket and a `clipboard_items` row).
    func uploadClipboard(name: String, data: Data) async throws {
        let token = try await accessToken()
        guard let userID = Self.userID(fromToken: token) else { throw Failure.signedOut }
        let encodedName = name.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? name
        var upload = URLRequest(url: URL(string:
            "\(Self.projectURL.absoluteString)/storage/v1/object/clipboard/\(userID)/\(encodedName)")!)
        upload.httpMethod = "POST"
        upload.setValue(Self.publishableKey, forHTTPHeaderField: "apikey")
        upload.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        upload.setValue("true", forHTTPHeaderField: "x-upsert")
        upload.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
        upload.httpBody = data
        let (uploadData, uploadResponse) = try await URLSession.shared.data(for: upload)
        try Self.check(uploadResponse, uploadData)

        var row = URLRequest(url: URL(string:
            "\(Self.projectURL.absoluteString)/rest/v1/clipboard_items?on_conflict=user_id,name")!)
        row.httpMethod = "POST"
        row.setValue(Self.publishableKey, forHTTPHeaderField: "apikey")
        row.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        row.setValue("application/json", forHTTPHeaderField: "Content-Type")
        row.setValue("resolution=merge-duplicates", forHTTPHeaderField: "Prefer")
        let sha256 = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        let now = ISO8601DateFormatter().string(from: Date())
        row.httpBody = try JSONSerialization.data(withJSONObject: [
            "name": name, "size": data.count, "sha256": sha256, "last_used": now,
        ])
        let (rowData, rowResponse) = try await URLSession.shared.data(for: row)
        try Self.check(rowResponse, rowData)
    }

    struct PairingState: Decodable {
        var status: String
        var username: String
        var host_keys: [String]
    }

    /// Asks the computer `deviceID` to let this phone's `publicKey` in; it shows `code`.
    /// Returns the request's id.
    func requestPairing(deviceID: String, requesterName: String, publicKey: String, code: String) async throws -> String {
        let body: [String: Any] = [
            "target_device_id": deviceID,
            "requester_name": requesterName,
            "public_key": publicKey,
            "code": code,
        ]
        let rows = try await rest("POST", "device_pairings?select=id", body: body)
        guard let id = (rows.first?["id"] as? String) else {
            throw Failure.server("The pairing request was not saved.")
        }
        return id
    }

    /// Where a pairing request stands.
    func pairingState(id: String) async throws -> PairingState? {
        let rows = try await rest("GET", "device_pairings?select=status,username,host_keys&id=eq.\(id)")
        guard let row = rows.first,
              let data = try? JSONSerialization.data(withJSONObject: row)
        else { return nil }
        return try JSONDecoder().decode(PairingState.self, from: data)
    }

    /// Withdraws a request not answered yet.
    func cancelPairing(id: String) async throws {
        _ = try await rest("DELETE", "device_pairings?id=eq.\(id)&status=eq.pending")
    }

    /// Asks the computer to take this phone's key out again.
    func requestUnpair(id: String) async throws {
        _ = try await rest("PATCH", "device_pairings?id=eq.\(id)", body: ["status": "revoke_requested"])
    }

    private func rest(_ method: String, _ path: String, body: [String: Any]? = nil) async throws -> [[String: Any]] {
        var request = URLRequest(url: URL(string: "\(Self.projectURL.absoluteString)/rest/v1/\(path)")!)
        request.httpMethod = method
        request.setValue(Self.publishableKey, forHTTPHeaderField: "apikey")
        request.setValue("Bearer \(try await accessToken())", forHTTPHeaderField: "Authorization")
        request.setValue("return=representation", forHTTPHeaderField: "Prefer")
        if let body {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
        }
        let (data, response) = try await URLSession.shared.data(for: request)
        try Self.check(response, data)
        return (try? JSONSerialization.jsonObject(with: data) as? [[String: Any]]) ?? []
    }

    /// The user id (`sub`) in an access token.
    private static func userID(fromToken token: String) -> String? {
        let parts = token.split(separator: ".")
        guard parts.count >= 2 else { return nil }
        var payload = String(parts[1]).replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        while payload.count % 4 != 0 { payload += "=" }
        guard let data = Data(base64Encoded: payload),
              let claims = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else { return nil }
        return claims["sub"] as? String
    }

    private func accessToken() async throws -> String {
        guard let current = tokens else { throw Failure.signedOut }
        if current.expiresAt.timeIntervalSinceNow > 60 {
            return current.accessToken
        }
        do {
            tokens = try await requestTokens(
                grant: "refresh_token",
                body: ["refresh_token": current.refreshToken],
                email: current.email
            )
        } catch Failure.server(let message) {
            // A refresh token that can no longer be used ends the session.
            signOut()
            throw Failure.server(message)
        }
        save()
        return tokens!.accessToken
    }

    private func requestTokens(grant: String, body: [String: String], email: String) async throws -> Tokens {
        var components = URLComponents(
            url: Self.projectURL.appendingPathComponent("auth/v1/token"),
            resolvingAgainstBaseURL: false
        )!
        components.queryItems = [URLQueryItem(name: "grant_type", value: grant)]
        var request = URLRequest(url: components.url!)
        request.httpMethod = "POST"
        request.setValue(Self.publishableKey, forHTTPHeaderField: "apikey")
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(body)
        let (data, response) = try await URLSession.shared.data(for: request)
        try Self.check(response, data)

        struct Answer: Decodable {
            var access_token: String
            var refresh_token: String
            var expires_in: Double
            var user: User?
            struct User: Decodable { var email: String? }
        }
        let answer = try JSONDecoder().decode(Answer.self, from: data)
        return Tokens(
            accessToken: answer.access_token,
            refreshToken: answer.refresh_token,
            expiresAt: Date().addingTimeInterval(answer.expires_in),
            email: answer.user?.email ?? email
        )
    }

    private func save() {
        if let tokens, let data = try? JSONEncoder().encode(tokens) {
            Keychain.write(Self.keychainAccount, String(decoding: data, as: UTF8.self))
        }
    }

    private static func check(_ response: URLResponse, _ data: Data) throws {
        guard let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) else {
            return
        }
        struct Problem: Decodable {
            var msg: String?
            var message: String?
            var error_description: String?
            var error_code: String?
        }
        let problem = try? JSONDecoder().decode(Problem.self, from: data)
        if problem?.error_code == "invalid_credentials" {
            throw Failure.server(String(localized: "Wrong email or password."))
        }
        let message = problem?.msg ?? problem?.message ?? problem?.error_description
            ?? HTTPURLResponse.localizedString(forStatusCode: http.statusCode)
        throw Failure.server(message)
    }
}
