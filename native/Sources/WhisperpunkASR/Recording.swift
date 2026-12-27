import Foundation
import AppKit
import AVFoundation

// A prepared engine can serve multiple holds; it is paused between captures.
// Only the serial worker writes the framed PCM protocol.
private final class RecorderCommands: @unchecked Sendable {
    private let condition = NSCondition()
    private var pending: [String] = []
    func push(_ command: String) { condition.lock(); pending.append(command); condition.signal(); condition.unlock() }
    func next(timeout: TimeInterval = 0.08) -> String? {
        condition.lock(); defer { condition.unlock() }
        let until = Date().addingTimeInterval(timeout)
        while pending.isEmpty { if !condition.wait(until: until) { return nil } }
        return pending.removeFirst()
    }
}
final class RecorderAudio: @unchecked Sendable {
    private let lock = NSLock()
    private var samples: [Float] = []
    private var ambient: AmbientSpeech?
    private var failure: String?
    private var accepting = false
    private var configurationChanged = false
    let rate: Int
    init(rate: Int) { self.rate = rate; samples.reserveCapacity(rate * 2) }
    func begin(handsFree: Bool = false) {
        lock.lock(); defer { lock.unlock() }
        samples.removeAll(keepingCapacity: false)
        ambient = handsFree ? AmbientSpeech(rate: rate) : nil
        accepting = true
    }
    func pause() { lock.lock(); accepting = false; lock.unlock() }
    func clear() { lock.lock(); samples.removeAll(keepingCapacity: false); ambient = nil; accepting = false; lock.unlock() }
    func fail(_ message: String) { lock.lock(); failure = message; lock.unlock() }
    func noteConfigurationChange() { lock.lock(); configurationChanged = true; lock.unlock() }
    func takeConfigurationChange() -> Bool {
        lock.lock(); defer { lock.unlock() }
        let changed = configurationChanged
        configurationChanged = false
        return changed
    }
    func append(_ buffer: AVAudioPCMBuffer) {
        guard let channels = buffer.floatChannelData, buffer.format.commonFormat == .pcmFormatFloat32,
              Int(buffer.format.sampleRate) == rate, buffer.format.channelCount > 0 else {
            fail("The microphone format changed. Hold your shortcut to retry."); return
        }
        let count = Int(buffer.frameLength), channelCount = Int(buffer.format.channelCount)
        lock.lock(); defer { lock.unlock() }
        guard accepting else { return }
        if ambient != nil {
            let interleaved = buffer.format.isInterleaved
            let mono = channelCount == 1 ? Array(UnsafeBufferPointer(start: channels[0], count: count)) :
                (0..<count).map { i -> Float in
                    var sample: Float = 0
                    for c in 0..<channelCount { sample += interleaved ? channels[0][i * channelCount + c] : channels[c][i] }
                    return sample / Float(channelCount)
                }
            ambient?.append(mono)
            return
        }
        let length = min(count, rate * 120 - samples.count)
        guard length > 0 else { return }
        if channelCount == 1 { samples.append(contentsOf: UnsafeBufferPointer(start: channels[0], count: length)) }
        else { for i in 0..<length { var mono: Float = 0; for c in 0..<channelCount { mono += buffer.format.isInterleaved ? channels[0][i * channelCount + c] : channels[c][i] }; samples.append(mono / Float(channelCount)) } }
    }
    func snapshot(seconds: Int? = nil) -> (pcm: [Float], error: String?) {
        lock.lock(); defer { lock.unlock() }
        let start = seconds.map { max(0, samples.count - $0 * rate) } ?? 0
        return (Array(samples[start...]), failure)
    }
    func status() -> (ready: Bool, level: Float, error: String?, speaking: Bool) {
        lock.lock(); defer { lock.unlock() }
        if let ambient { return (ambient.hasAudio, ambient.level, failure, ambient.speaking) }
        let tail = samples.suffix(1024)
        let rms = sqrt(tail.reduce(Float(0)) { $0 + $1 * $1 } / Float(max(1, tail.count)))
        return (!samples.isEmpty, rms, failure, false)
    }
    func previewLive() -> ([Float], Double)? {
        lock.lock(); defer { lock.unlock() }
        return ambient?.preview()
    }
    func confirmLive(_ end: Double) {
        lock.lock(); defer { lock.unlock() }
        ambient?.confirm(end)
    }
    func liveOverflow() -> Bool {
        lock.lock(); defer { lock.unlock() }
        return ambient?.takeOverflow() ?? false
    }
    func takeUtterance() -> ([Float], Double)? {
        lock.lock(); defer { lock.unlock() }
        guard let pcm = ambient?.takeUtterance(), let end = ambient?.completedAt else { return nil }
        return (pcm, end)
    }
}

enum MicrophoneWorker {
    private static func send(_ header: [String: Any], pcm: [Float]? = nil) {
        reply(header)
        if let pcm { pcm.withUnsafeBytes { FileHandle.standardOutput.write(Data($0)) } }
    }
    private static func stage(_ text: String) { send(["event": "stage", "stage": text]) }
    private static func audio(_ event: String, _ audio: RecorderAudio, seconds: Int? = nil) {
        let value = audio.snapshot(seconds: seconds)
        let pcm = value.error == nil ? value.pcm : []
        send(["event": event, "samples": pcm.count, "sample_rate": audio.rate, "error": value.error as Any? ?? NSNull()], pcm: pcm)
    }
    @MainActor static func run(persistent: Bool = false) {
        // A real Cocoa main loop also handles audio route/permission events.
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        Thread { record(persistent: persistent); exit(0) }.start()
        app.run()
    }
    private static func record(persistent: Bool) {
        let commands = RecorderCommands()
        Thread {
            while let line = readLine() { commands.push(line) }
            // The supervisor disappeared. Never leave an orphan microphone.
            exit(0)
        }.start()
        let permission = AVCaptureDevice.authorizationStatus(for: .audio)
        stage("recorder pid=\(ProcessInfo.processInfo.processIdentifier) backend=AVAudioEngine permission=\(permission == .authorized ? "authorized" : "unavailable")")
        guard permission == .authorized else { send(["event": "started", "error": "Enable microphone access in Selflayer Settings."]); return }
        stage("selecting input device")
        let engine = AVAudioEngine()
        let input = engine.inputNode
        stage("reading input format")
        let format = input.outputFormat(forBus: 0)
        let rate = Int(format.sampleRate)
        guard (8000...192000).contains(rate), format.channelCount > 0, format.commonFormat == .pcmFormatFloat32 else {
            send(["event": "started", "error": "The microphone reported an unsupported input format."]); return
        }
        stage("opening input: \(rate) Hz, \(format.channelCount) channels")
        let audioState = RecorderAudio(rate: rate)
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in audioState.append(buffer) }
        let observer = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil) { _ in
            // Bluetooth can change the output profile during mic startup. Check
            // the input and engine on the worker, outside this notification queue.
            audioState.noteConfigurationChange()
        }
        defer { NotificationCenter.default.removeObserver(observer); engine.stop(); input.removeTap(onBus: 0) }
        engine.prepare()
        func start(handsFree: Bool = false) -> Bool {
            if let error = audioState.status().error { send(["event": "started", "error": error]); return false }
            audioState.begin(handsFree: handsFree)
            stage("starting input stream")
            do { try engine.start() }
            catch { send(["event": "started", "error": "Could not start microphone: \(error.localizedDescription)"]); return false }
            stage("waiting for audio frames")
            return true
        }
        var capturing = false
        if persistent {
            send(["event": "prepared"])
        } else {
            guard start() else { return }; capturing = true
        }
        var ready = false
        var handsFree = false
        var speaking = false
        var routeRestarts = 0
        while true {
            if let command = commands.next(timeout: capturing && !ready ? 0.01 : (capturing && handsFree ? 0.035 : 0.08)) {
                switch command {
                case let mode where (mode == "start" || mode == "start-ambient") && persistent && !capturing:
                    handsFree = mode == "start-ambient"
                    guard start(handsFree: handsFree) else { return }
                    capturing = true; ready = false; speaking = false; routeRestarts = 0
                // Cumulative snapshots let the speech worker skip exactly the
                // samples already fed to its stream, even after queued drafts
                // are coalesced. The existing two-minute limit bounds memory.
                case let cmd where capturing && handsFree && cmd.hasPrefix("confirm "):
                    if let end = Double(cmd.dropFirst(8)) { audioState.confirmLive(end) }
                case "preview" where capturing: audio("preview", audioState)
                case "stop":
                    if persistent {
                        audioState.pause()
                        engine.pause()
                        guard !engine.isRunning else { send(["event": "failed", "message": "Microphone did not pause"]); return }
                        audio("stopped", audioState)
                        audioState.clear(); capturing = false; ready = false
                    } else { audio("stopped", audioState); return }
                case "quit": return
                default: send(["event": "failed", "message": "Unknown microphone command"]); return
                }
            } else {
                if audioState.takeConfigurationChange() {
                    // Retire a prepared graph so the next hold uses the current input.
                    guard capturing else { stage("Audio configuration changed while paused"); return }
                    let hardware = input.inputFormat(forBus: 0)
                    let running = engine.isRunning
                    stage("audio configuration changed: running=\(running) input=\(hardware.sampleRate) Hz/\(hardware.channelCount)")
                    guard hardware.sampleRate == format.sampleRate, hardware.channelCount == format.channelCount else {
                        send(["event": "failed", "message": "The microphone format changed. Hold your shortcut to retry."]); return
                    }
                    if !running {
                        guard routeRestarts < 2 else {
                            send(["event": "failed", "message": "The microphone route did not stabilize. Hold your shortcut to retry."]); return
                        }
                        routeRestarts += 1
                        stage("restarting input stream after configuration change")
                        do { try engine.start() }
                        catch { send(["event": "failed", "message": "Could not restart microphone: \(error.localizedDescription)"]); return }
                    }
                }
                let state = audioState.status()
                if let error = state.error { send(["event": "failed", "message": error]); return }
                if capturing && !ready && state.ready { send(["event": "started", "error": NSNull()]); ready = true }
                if capturing && ready { send(["event": "meter", "level": state.level]) }
                if handsFree && audioState.liveOverflow() {
                    send(["event":"utterance", "end":0, "samples":0, "sample_rate":audioState.rate,
                          "error":"Live · More than 32 seconds. Please split the request."])
                }
                if let (pcm, end) = audioState.takeUtterance() {
                    send(["event": "utterance", "end": end, "samples": pcm.count, "sample_rate": audioState.rate, "error": NSNull()], pcm: pcm)
                }
                if handsFree, let (pcm, end) = audioState.previewLive() {
                    send(["event":"candidate", "end":end, "samples":pcm.count, "sample_rate":audioState.rate], pcm:pcm)
                }
                if state.speaking && !speaking { send(["event": "speech_started"]) }
                speaking = state.speaking
            }
        }
    }
}
