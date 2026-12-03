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
