import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// Sending photos and files into a session: each goes to the host's clipboard folder (and the
/// account's clipboard), and its path on the host goes into the input field, for a program such
/// as an AI agent to read.
enum Attachments {
    /// Files up to this size can be sent, as on the desktop.
    static let maxBytes = 20 << 20

    /// A file name like the desktop's: `20261204-034313-screenshot.png`.
    static func name(original: String) -> String {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyyMMdd-HHmmss"
        formatter.locale = Locale(identifier: "en_US_POSIX")
        // The path is put into the input field to be used in commands, so the name keeps to
        // letters, digits and `-_.+,@=`: no spaces, quotes or other characters a shell reads.
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-_.+,@="))
        var base = original.unicodeScalars.map { allowed.contains($0) ? String($0) : "_" }.joined()
        while base.contains("__") { base = base.replacingOccurrences(of: "__", with: "_") }
        while base.hasPrefix(".") { base.removeFirst() }
        if base.isEmpty { base = "file" }
        if base.count > 150 { base = String(base.suffix(150)) }
        return "\(formatter.string(from: Date()))-\(base)"
    }

    /// A photo as a file: PNG and JPEG as they are, other formats (such as HEIC) as JPEG, which
    /// programs on the host read more readily.
    static func photoFile(_ data: Data) -> (data: Data, ext: String)? {
        if data.starts(with: [0x89, 0x50, 0x4E, 0x47]) { return (data, "png") }
        if data.starts(with: [0xFF, 0xD8, 0xFF]) { return (data, "jpg") }
        guard let image = UIImage(data: data), let jpeg = image.jpegData(compressionQuality: 0.85) else {
            return nil
        }
        return (jpeg, "jpg")
    }
}

/// The camera, for taking a photo to send.
struct CameraPicker: UIViewControllerRepresentable {
    let done: (UIImage?) -> Void

    func makeUIViewController(context: Context) -> UIImagePickerController {
        let picker = UIImagePickerController()
        picker.sourceType = .camera
        picker.delegate = context.coordinator
        return picker
    }

    func updateUIViewController(_ controller: UIImagePickerController, context: Context) {}

    func makeCoordinator() -> Coordinator { Coordinator(done: done) }

    final class Coordinator: NSObject, UIImagePickerControllerDelegate, UINavigationControllerDelegate {
        let done: (UIImage?) -> Void
        init(done: @escaping (UIImage?) -> Void) { self.done = done }

        func imagePickerController(
            _ picker: UIImagePickerController,
            didFinishPickingMediaWithInfo info: [UIImagePickerController.InfoKey: Any]
        ) {
            done(info[.originalImage] as? UIImage)
        }

        func imagePickerControllerDidCancel(_ picker: UIImagePickerController) {
            done(nil)
        }
    }
}

/// The session's text (history and screen) in a native text view, to select and copy any part.
struct SelectTextView: View {
    let text: String
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            SelectableText(text: text)
                .navigationTitle("Select text")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Copy all") {
                            UIPasteboard.general.string = text
                            dismiss()
                        }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { dismiss() }
                    }
                }
        }
    }
}

private struct SelectableText: UIViewRepresentable {
    let text: String

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.isEditable = false
        view.isSelectable = true
        view.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
        view.backgroundColor = .systemBackground
        view.textColor = .label
        view.text = text
        view.textContainerInset = UIEdgeInsets(top: 8, left: 6, bottom: 8, right: 6)
        DispatchQueue.main.async {
            view.scrollRangeToVisible(NSRange(location: max(0, (text as NSString).length - 1), length: 1))
        }
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {}
}
