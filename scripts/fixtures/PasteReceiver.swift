import AppKit

// The keyboard responder really edits text even when AXFocusedUIElement is
// absent, as observed in the Codex window that was routed to Notes.
@objc(WhisperpunkPasteReceiver)
final class ReceiverApp: NSApplication {
    var hideFocusedElement = false
    override var accessibilityFocusedUIElement: Any? {
        hideFocusedElement ? nil : super.accessibilityFocusedUIElement
    }
}

final class PasteCheck: NSObject, NSApplicationDelegate {
    let window = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 420, height: 130),
                          styleMask: [.titled, .closable], backing: .buffered, defer: false)
    let editor = NSTextView()
    let whisperpunk = CommandLine.arguments[1]
    let report = URL(fileURLWithPath: CommandLine.arguments[2])
    var runs: [[String: Any]] = []

    func applicationDidFinishLaunching(_ notification: Notification) {
        let menu = NSMenu()
        let appItem = NSMenuItem()
        menu.addItem(appItem)
        appItem.submenu = NSMenu(title: "Paste Check")
        let edit = NSMenuItem()
        menu.addItem(edit)
        edit.submenu = NSMenu(title: "Edit")
        edit.submenu?.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        NSApp.mainMenu = menu
        window.title = "Selflayer disposable paste check"
        editor.isRichText = false
        window.contentView = editor
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        window.makeFirstResponder(editor)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { self.check(0) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 25) { self.finish("Paste check timed out") }
    }

    func finish(_ error: String? = nil) {
        var result: [String: Any] = ["passed": error == nil, "runs": runs]
        if let error { result["error"] = error }
        try! JSONSerialization.data(withJSONObject: result).write(to: report)
        NSApp.terminate(nil)
    }

    func check(_ index: Int) {
        guard let app = NSApp as? ReceiverApp, app.isActive, window.firstResponder === editor,
              let id = Bundle.main.bundleIdentifier else { finish("Test editor lost focus"); return }
        app.hideFocusedElement = index > 0
        let marker = "Selflayer paste check \(index + 1)"
        let step = report.deletingLastPathComponent().appendingPathComponent("step-\(index).json")
        editor.string = ""
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/open")
        process.arguments = ["-W", "-g", "-n", whisperpunk, "--args", "--check-paste", marker,
                             "--paste-target", id, "--paste-report", step.path]
        process.terminationHandler = { _ in DispatchQueue.main.async {
            guard let data = try? Data(contentsOf: step),
                  let outcome = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            else { self.finish("Missing paste report"); return }
            let role = outcome["ax_role"] as? String, target = outcome["paste_target"] as? String
            let exact = self.editor.string == marker
            self.runs.append(["target": target ?? "missing", "ax_role": role ?? "none", "exact": exact])
            let expected = index == 0 ? target == "editor" : target == "responder" && role == nil
            guard expected, exact, outcome["pasted"] as? Bool == true else {
                self.finish(outcome["error"] as? String ?? "Unexpected route or text"); return
            }
            if index == 2 { self.finish() } else { self.check(index + 1) }
        }}
        do { try process.run() } catch { finish(error.localizedDescription) }
    }
}

let app = ReceiverApp.shared
app.setActivationPolicy(.regular)
let check = PasteCheck()
app.delegate = check
withExtendedLifetime(check) { app.run() }
