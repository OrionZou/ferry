import Foundation
import os

/// The app's logs, readable in Console.app with the phone attached (subsystem
/// `dev.ferry.FerryMobile`).
enum Log {
    static let connect = Logger(subsystem: "dev.ferry.FerryMobile", category: "connect")
}

/// Connects to the first of a host's addresses that answers. Address `i` is tried `i` staggers
/// after the first, or as soon as every earlier one has failed, and the first that connects and
/// passes the check wins; the others are disconnected when they finish. An answer that says the
/// host was reached but refuses (wrong key, changed host key, no worker) ends the race at once:
/// other addresses of the same host would answer the same.
@MainActor
final class AddressRace {
    private let target: String
    private let configs: [HostConfig]
    private let stagger: Duration
    private var continuation: CheckedContinuation<(FerryHost, HostStatus, String), Error>?
    private var started = 0
    private var failed = 0
    private var firstError: Error?
    private let begin = Date()

    private init(target: String, configs: [HostConfig], stagger: Duration) {
        self.target = target
        self.configs = configs
        self.stagger = stagger
    }

    static func run(target: String, configs: [HostConfig], stagger: Duration) async throws -> (FerryHost, HostStatus, String) {
        let race = AddressRace(target: target, configs: configs, stagger: stagger)
        return try await withCheckedThrowingContinuation { continuation in
            race.continuation = continuation
            race.startNext()
        }
    }

    /// Starts the next address, and schedules the one after it.
    private func startNext() {
        guard continuation != nil, started < configs.count else { return }
        let index = started
        started += 1
        let config = configs[index]
        let address = config.host
        let attemptStart = Date()
        Task.detached {
            let result = Result { () throws -> (FerryHost, HostStatus) in
                let host = try FerryHost(config: config)
                do {
                    return (host, try host.check())
                } catch {
                    host.disconnect()
                    throw error
                }
            }
            await self.finished(index: index, address: address, since: attemptStart, result: result)
        }
        if started < configs.count {
            let next = started
            Task {
                try? await Task.sleep(for: stagger)
                if self.started == next { self.startNext() }
            }
        }
    }

    private func finished(index: Int, address: String, since start: Date, result: Result<(FerryHost, HostStatus), Error>) {
        let took = AppModel.elapsed(since: start)
        switch result {
        case .success(let (host, status)):
            guard let continuation else {
                Log.connect.notice("\(self.target, privacy: .public): \(address, privacy: .public) answered too late (\(took, privacy: .public))")
                Task.detached { host.disconnect() }
                return
            }
            Log.connect.notice("\(self.target, privacy: .public): \(address, privacy: .public) answered in \(took, privacy: .public)")
            self.continuation = nil
            continuation.resume(returning: (host, status, address))
        case .failure(let error):
            Log.connect.notice("\(self.target, privacy: .public): \(address, privacy: .public) failed after \(took, privacy: .public): \(String(describing: error), privacy: .public)")
            guard let continuation else { return }
            if let error = error as? FerryError, Self.ends(error) {
                self.continuation = nil
                continuation.resume(throwing: error)
                return
            }
            if firstError == nil { firstError = error }
            failed += 1
            if failed == configs.count {
                self.continuation = nil
                continuation.resume(throwing: firstError ?? error)
            } else if failed == started {
                // Every address tried so far failed: the next one need not wait its turn.
                startNext()
            }
        }
    }

    /// Whether an error means the host itself answered.
    private static func ends(_ error: FerryError) -> Bool {
        switch error {
        case .AuthFailed, .HostKeyChanged, .WorkerMissing, .PasswordRejected: return true
        case .Failed: return false
        }
    }
}
