import Foundation
import SwiftUI

/// What the Rust core borrows from the app for session sharing: the account's access token and
/// HTTP requests. Called on the core's background threads, which may wait.
final class AppAccountLink: AccountLink, @unchecked Sendable {
    private let supabase: Supabase

    init(supabase: Supabase) {
        self.supabase = supabase
    }

    func accessToken() throws -> String {
        let supabase = self.supabase
        return try waitFor { try await supabase.currentAccessToken() }
    }

    func http(call: HttpCall) throws -> HttpAnswer {
        guard let url = URL(string: call.url) else {
            throw FerryError.Failed(message: "bad URL")
        }
        var request = URLRequest(url: url)
        request.httpMethod = call.method
        request.timeoutInterval = call.timeoutSeconds
        for (name, value) in call.headers {
            request.setValue(value, forHTTPHeaderField: name)
        }
        request.httpBody = call.body
        let finished = request
        return try waitFor {
            let (data, response) = try await URLSession.shared.data(for: finished)
            let status = (response as? HTTPURLResponse)?.statusCode ?? 0
            return HttpAnswer(status: UInt16(clamping: status), body: data)
        }
    }
}

/// Runs async work from a thread that may block until it is done.
private final class ResultBox<T>: @unchecked Sendable {
    var result: Result<T, Error>?
}

private func waitFor<T: Sendable>(_ work: @escaping @Sendable () async throws -> T) throws -> T {
    let box = ResultBox<T>()
    let done = DispatchSemaphore(value: 0)
    Task.detached {
        do {
            box.result = .success(try await work())
        } catch {
            box.result = .failure(error)
        }
        done.signal()
    }
    done.wait()
    switch box.result! {
    case .success(let value):
        return value
    case .failure(let error as FerryError):
        throw error
    case .failure(let error):
        throw FerryError.Failed(message: error.localizedDescription)
    }
}

/// A message from the core, in the app's language when there is a translation for it.
func coreText(_ message: String) -> String {
    // Messages with a detail after a fixed start: the start is translated.
    for start in ["Could not share the session: ", "Could not reach the shared session: "] {
        if message.hasPrefix(start) {
            return NSLocalizedString(start, comment: "") + message.dropFirst(start.count)
        }
    }
    return NSLocalizedString(message, comment: "")
}

extension ShareRole {
    var title: LocalizedStringKey {
        switch self {
        case .reader: return "Can view"
        case .editor: return "Can edit"
        }
    }
}

/// Sharing the session on screen: its link, who watches, and what they may do.
@MainActor
final class ShareController: ObservableObject {
    enum State: Equatable {
        case off
        case starting
        case on(link: String)
        case ended(String)
    }

    @Published private(set) var state = State.off
    @Published private(set) var participants: [ShareParticipant] = []
    /// What anyone with the link may do; nil when only invited accounts may join.
    @Published private(set) var linkRole: ShareRole?
    @Published private(set) var requests: [RoleRequest] = []
    @Published var notice: String?

    private var share: SessionShare?
    private var events: ShareEvents?

    var isSharing: Bool {
        switch state {
        case .starting, .on: return true
        case .off, .ended: return false
        }
    }

    var link: String? {
        if case .on(let link) = state { return link }
        return nil
    }

    var presentCount: Int {
        participants.filter(\.present).count
    }

    func start(terminal: TerminalController, model: AppModel) {
        guard !isSharing else { return }
        state = .starting
        participants = []
        requests = []
        linkRole = nil
        Task {
            do {
                let account = try await model.supabase.shareAccount()
                let events = ShareEvents(controller: self)
                guard let share = terminal.share(account: account, link: model.accountLink, listener: events) else {
                    state = .ended(String(localized: "The session is not connected yet."))
                    return
                }
                self.events = events
                self.share = share
            } catch {
                state = .ended(String(localized: "Sign in to share sessions."))
            }
        }
    }

    func stop() {
        share?.stop()
    }

    func setLinkRole(_ role: ShareRole?) {
        share?.setLinkRole(role: role)
    }

    func setRole(_ participant: ShareParticipant, _ role: ShareRole) {
        if participant.participantId.isEmpty {
            share?.setAccountRole(userId: participant.userId, role: role)
        } else {
            share?.setRole(participantId: participant.participantId, role: role)
        }
    }

    func answer(_ request: RoleRequest, approve: Bool) {
        share?.answerRoleRequest(requestId: request.requestId, approve: approve)
        requests.removeAll { $0.requestId == request.requestId }
    }

    func invite(_ emails: [String], role: ShareRole) {
        share?.invite(emails: emails, role: role)
    }

    func remove(_ participant: ShareParticipant) {
        share?.removeGuest(userId: participant.userId)
    }

    // Called by `ShareEvents` on the main thread.

    fileprivate func shared(_ link: String) {
        state = .on(link: link)
        // Open to anyone with the link, to watch; edit access is given per viewer.
        share?.setLinkRole(role: .reader)
    }

    fileprivate func ended(_ reason: String) {
        state = reason.isEmpty ? .off : .ended(coreText(reason))
        share = nil
        events = nil
        participants = []
        requests = []
    }

    fileprivate func update(participants: [ShareParticipant]) { self.participants = participants }
    fileprivate func update(linkRole: ShareRole?) { self.linkRole = linkRole }
    fileprivate func add(_ request: RoleRequest) { requests.append(request) }
    fileprivate func cancel(requestId: String) { requests.removeAll { $0.requestId == requestId } }
}

/// The core's callbacks for a share, passed on to the controller on the main thread.
private final class ShareEvents: ShareListener, @unchecked Sendable {
    weak var controller: ShareController?

    init(controller: ShareController) {
        self.controller = controller
    }

    private func onMain(_ work: @escaping @MainActor (ShareController) -> Void) {
        DispatchQueue.main.async { [weak self] in
            guard let controller = self?.controller else { return }
            MainActor.assumeIsolated { work(controller) }
        }
    }

    func onShared(link: String) { onMain { $0.shared(link) } }
    func onParticipants(participants: [ShareParticipant]) { onMain { $0.update(participants: participants) } }
    func onLinkRole(role: ShareRole?) { onMain { $0.update(linkRole: role) } }
    func onRoleRequest(request: RoleRequest) { onMain { $0.add(request) } }
    func onRoleRequestCancelled(requestId: String) { onMain { $0.cancel(requestId: requestId) } }
    func onNotice(message: String) { onMain { $0.notice = coreText(message) } }
    func onEnded(reason: String) { onMain { $0.ended(reason) } }
}
