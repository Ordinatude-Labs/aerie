// The iOS platform bridge for the Rust window: biometric unlock, the text document picker, and
// the clipboard. Rust calls these through the C ABI from crates/desktop/src/mobile.rs.
//
// The simulator has no enrolled Face ID/Touch ID by default, so aerieIosBiometricUnlock returns 1
// (unavailable) there and the client opens without a prompt. Verification on a real device is
// still required (ADR 0031).

import Foundation
import LocalAuthentication
import UIKit
import UniformTypeIdentifiers

private final class AerieBiometricResult {
    var success = false
}

@_cdecl("aerie_ios_biometric_unlock")
public func aerieIosBiometricUnlock(_ reason: UnsafePointer<CChar>?) -> Int32 {
    let context = LAContext()
    var error: NSError?
    guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error) else {
        return 1
    }
    let text = reason.map { String(cString: $0) } ?? "Unlock Aerie"
    let semaphore = DispatchSemaphore(value: 0)
    let result = AerieBiometricResult()
    context.evaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, localizedReason: text) {
        success, _ in
        result.success = success
        semaphore.signal()
    }
    if semaphore.wait(timeout: .now() + 120) == .timedOut {
        return 2
    }
    return result.success ? 0 : 2
}

@_cdecl("aerie_ios_copy_text")
public func aerieIosCopyText(_ text: UnsafePointer<CChar>?) {
    guard let text = text else { return }
    let value = String(cString: text)
    DispatchQueue.main.async {
        UIPasteboard.general.string = value
    }
}

private final class AeriePickResult {
    var url: URL?
}

private final class AeriePickerDelegate: NSObject, UIDocumentPickerDelegate {
    var completion: ((URL?) -> Void)?

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard let url = urls.first else {
            completion?(nil)
            return
        }
        let scoped = url.startAccessingSecurityScopedResource()
        let destination = FileManager.default.temporaryDirectory
            .appendingPathComponent(url.lastPathComponent)
        try? FileManager.default.removeItem(at: destination)
        do {
            try FileManager.default.copyItem(at: url, to: destination)
            if scoped {
                url.stopAccessingSecurityScopedResource()
            }
            completion?(destination)
        } catch {
            if scoped {
                url.stopAccessingSecurityScopedResource()
            }
            completion?(nil)
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        completion?(nil)
    }
}

private var aeriePickerDelegate: AeriePickerDelegate?

@_cdecl("aerie_ios_pick_file")
public func aerieIosPickFile(_ out: UnsafeMutablePointer<CChar>?, _ len: UInt) -> Int32 {
    guard let out = out, len > 0 else {
        return 2
    }
    let semaphore = DispatchSemaphore(value: 0)
    let result = AeriePickResult()
    DispatchQueue.main.async {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let scene = scenes.first(where: { $0.activationState == .foregroundActive }) ?? scenes.first
        guard let scene = scene,
              let window = scene.windows.first(where: { $0.isKeyWindow }) ?? scene.windows.first,
              let root = window.rootViewController else {
            semaphore.signal()
            return
        }
        let picker = UIDocumentPickerViewController(
            forOpeningContentTypes: [
                UTType.text,
                UTType.sourceCode,
                UTType.json,
                UTType.commaSeparatedText,
                UTType.data,
            ],
            asCopy: true
        )
        let delegate = AeriePickerDelegate()
        delegate.completion = { url in
            result.url = url
            aeriePickerDelegate = nil
            semaphore.signal()
        }
        aeriePickerDelegate = delegate
        picker.delegate = delegate
        var top = root
        while let presented = top.presentedViewController {
            top = presented
        }
        top.present(picker, animated: true)
    }
    if semaphore.wait(timeout: .now() + 300) == .timedOut {
        return 2
    }
    guard let url = result.url else {
        return 1
    }
    let bytes = Array(url.path.utf8CString)
    guard bytes.count <= Int(len) else {
        return 2
    }
    for (index, byte) in bytes.enumerated() {
        out[index] = byte
    }
    return 0
}
