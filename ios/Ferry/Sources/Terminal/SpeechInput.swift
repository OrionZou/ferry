import AVFoundation
import Speech
import SwiftUI

/// Hold-to-talk dictation with the iPhone's speech recognition, in the user's language
/// (Chinese or English). What is heard shows as it comes, for the user to check before sending.
@MainActor
final class SpeechInput: ObservableObject {
    @Published private(set) var listening = false
    /// What was heard so far in this take.
    @Published private(set) var transcript = ""
    @Published var error: String?

    private let audioEngine = AVAudioEngine()
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var task: SFSpeechRecognitionTask?
    private lazy var recognizer: SFSpeechRecognizer? = {
        let chinese = Locale.preferredLanguages.first?.hasPrefix("zh") == true
        return SFSpeechRecognizer(locale: Locale(identifier: chinese ? "zh-CN" : "en-US"))
    }()

    func start() {
        guard !listening else { return }
        authorize(microphone: true) { self.begin() }
    }

    #if DEBUG
    /// Transcribes an audio file the way `start` transcribes the microphone (debug test runs).
    func transcribe(file: URL) {
        guard !listening else { return }
        authorize(microphone: false) {
            guard let recognizer = self.recognizer, recognizer.isAvailable else {
                self.error = String(localized: "Speech recognition is not available right now.")
                return
            }
            let request = SFSpeechURLRecognitionRequest(url: file)
            request.shouldReportPartialResults = true
            request.addsPunctuation = true
            self.listening = true
            self.task = recognizer.recognitionTask(with: request) { result, failure in
                Task { @MainActor in
                    if let result {
                        self.transcript = result.bestTranscription.formattedString
                    }
                    if let failure, result == nil {
                        self.error = failure.localizedDescription
                    }
                    if failure != nil || result?.isFinal == true {
                        self.finish()
                    }
                }
            }
        }
    }
    #endif

    /// Asks for speech recognition (and the microphone) once, then runs `then`.
    private func authorize(microphone: Bool, then: @escaping @MainActor () -> Void) {
        error = nil
        transcript = ""
        SFSpeechRecognizer.requestAuthorization { status in
            Task { @MainActor in
                guard status == .authorized else {
                    self.error = String(localized: "Allow speech recognition for Ferry in Settings.")
                    return
                }
                guard microphone else {
                    then()
                    return
                }
                AVAudioApplication.requestRecordPermission { granted in
                    Task { @MainActor in
                        if granted {
                            then()
                        } else {
                            self.error = String(localized: "Allow the microphone for Ferry in Settings.")
                        }
                    }
                }
            }
        }
    }

    private func begin() {
        guard let recognizer, recognizer.isAvailable else {
            error = String(localized: "Speech recognition is not available right now.")
            return
        }
        do {
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.record, mode: .measurement, options: .duckOthers)
            try session.setActive(true, options: .notifyOthersOnDeactivation)

            let request = SFSpeechAudioBufferRecognitionRequest()
            request.shouldReportPartialResults = true
            request.addsPunctuation = true
            self.request = request

            let input = audioEngine.inputNode
            input.removeTap(onBus: 0)
            input.installTap(onBus: 0, bufferSize: 1024, format: input.outputFormat(forBus: 0)) { buffer, _ in
                request.append(buffer)
            }
            audioEngine.prepare()
            try audioEngine.start()
            listening = true

            task = recognizer.recognitionTask(with: request) { result, failure in
                Task { @MainActor in
                    if let result {
                        self.transcript = result.bestTranscription.formattedString
                    }
                    if failure != nil || result?.isFinal == true {
                        self.finish()
                    }
                }
            }
        } catch {
            self.error = error.localizedDescription
            finish()
        }
    }

    /// Stops listening; the last words still arrive in `transcript`.
    func stop() {
        guard listening else { return }
        request?.endAudio()
        audioEngine.stop()
        audioEngine.inputNode.removeTap(onBus: 0)
        listening = false
    }

    private func finish() {
        if audioEngine.isRunning {
            audioEngine.stop()
            audioEngine.inputNode.removeTap(onBus: 0)
        }
        request = nil
        task = nil
        listening = false
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}
