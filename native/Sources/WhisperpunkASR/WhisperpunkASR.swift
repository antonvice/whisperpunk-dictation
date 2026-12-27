import Foundation
import AppKit
import AVFoundation


// stdout is the protocol; SDK diagnostics remain on stderr / unified logging.
func reply(_ value: [String: Any]) {
    if let data = try? JSONSerialization.data(withJSONObject: value) {
        FileHandle.standardOutput.write(data + Data([10]))
    }
}

@main struct WhisperpunkASR {
    @MainActor static func main() {
        if CommandLine.arguments.contains("--record") || CommandLine.arguments.contains("--record-service") {
            MicrophoneWorker.run(persistent: CommandLine.arguments.contains("--record-service")); return
        }
        Task { @MainActor in await commands(); exit(0) }
        dispatchMain()
    }
    @MainActor static func commands() async {
        if CommandLine.arguments.contains("--microphone") {
            let mic = await AVCaptureDevice.requestAccess(for: .audio)
            reply(["microphone": mic]); return
        }
        if CommandLine.arguments.contains("--paste") {
            let text = String(data: FileHandle.standardInput.readDataToEndOfFile(), encoding: .utf8) ?? ""
            guard AXIsProcessTrusted() else { reply(["error": "Enable Selflayer in Accessibility to paste."]); return }
            let board = NSPasteboard.general
            let saved = (board.pasteboardItems ?? []).map { item in
                item.types.compactMap { type -> (NSPasteboard.PasteboardType, Data)? in
                    guard let data = item.data(forType: type) else { return nil }; return (type, data)
                }
            }
            board.clearContents(); board.setString(text, forType: .string)
            let count = board.changeCount
            let source = CGEventSource(stateID: .combinedSessionState)
            let down = CGEvent(keyboardEventSource: source, virtualKey: 9, keyDown: true)
            let up = CGEvent(keyboardEventSource: source, virtualKey: 9, keyDown: false)
            down?.flags = .maskCommand; up?.flags = .maskCommand
            down?.post(tap: .cghidEventTap); up?.post(tap: .cghidEventTap)
            try? await Task.sleep(for: .milliseconds(450))
            if board.changeCount == count {
                board.clearContents()
                board.writeObjects(saved.map { pairs in
                    let item = NSPasteboardItem(); for (type, data) in pairs { item.setData(data, forType: type) }; return item
                })
            }
            reply(["ok": true]); return
        }
        reply(["error": "This helper only handles microphone permission and paste."])
    }
}
