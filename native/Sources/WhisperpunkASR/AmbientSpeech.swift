import Foundation

/// Bounded, on-device speech segmentation for an explicitly enabled microphone.
struct AmbientSpeech {
    let rate: Int
    private(set) var level: Float = 0
    private(set) var hasAudio = false
    private var noise: Float = 0.002
    private var lead: [Float] = []
    private var phrase: [Float] = []
    private var voicedFrames = 0
    private var quietFrames = 0
    private var discarding = false
    private var voiceEnd = 0.0
    private var previewed = false
    private var attempts = 0
    private var quick = false
    private(set) var overflow = false

    // Keep the decoder's trailing context without waiting for real silence.
    mutating func preview() -> ([Float], Double)? {
        guard speaking, !previewed, attempts < 2, phrase.count <= rate * 6,
              quietFrames >= rate * 16 / 100, quietFrames < rate * 7 / 10 else { return nil }
        previewed = true
        attempts += 1
        return (phrase + Array(repeating: 0, count: rate * 7 / 10 - quietFrames), voiceEnd)
    }

    mutating func confirm(_ end: Double) {
        guard previewed, abs(end - voiceEnd) < 0.000001 else { return }
        quick = true
    }

    mutating func takeOverflow() -> Bool {
        defer { overflow = false }
        return overflow
    }

    private(set) var completedAt: Double = 0
    private var completed: [Float]?
    var speaking: Bool { !discarding && voicedFrames >= rate / 5 }

    init(rate: Int) {
        self.rate = rate
    }

    mutating func append(_ pcm: [Float]) {
        guard !pcm.isEmpty else { return }
        hasAudio = true
        level = sqrt(pcm.reduce(0) { $0 + $1 * $1 } / Float(pcm.count))
        let voiced = level >= max(0.005, 2.8 * noise)
        if !voiced { noise = noise * 0.98 + level * 0.02 }
        quietFrames = voiced ? 0 : quietFrames + pcm.count
        // Resumed speech invalidates both the snapshot and any late confirmation.
        if voiced {
            voiceEnd = ProcessInfo.processInfo.systemUptime
            previewed = false
            quick = false
        }
        // Keep the previous pause for ordinary short sentences. Only longer
        // speech needs extra room for a breath between clauses.
        let pause = quick ? 32 : (discarding || phrase.count >= 5 * rate ? 110 : 70)
        let endOfUtterance = quietFrames >= rate * pause / 100

        if discarding {
            // Avoid splitting a long conversation into executable fragments.
            if endOfUtterance { resetPhrase() }
            return
        }
        if phrase.isEmpty {
            voicedFrames = voiced ? voicedFrames + pcm.count : 0
            lead.append(contentsOf: pcm)
            let leadLimit = rate * 35 / 100
            if lead.count > leadLimit { lead.removeFirst(lead.count - leadLimit) }
            if voicedFrames >= rate / 11 { phrase = lead; lead.removeAll(keepingCapacity: true) }
            return
        }
        if voiced { voicedFrames += pcm.count }
        phrase.append(contentsOf: pcm)
        if phrase.count > rate * 32 {
            overflow = true
            phrase.removeAll(keepingCapacity: true)
            discarding = true
        } else if endOfUtterance {
            if voicedFrames >= rate / 5 && completed == nil {
                completedAt = voiceEnd
                completed = phrase + Array(repeating: 0, count: max(0, rate * 7 / 10 - quietFrames))
            }
            resetPhrase()
        }
    }

    mutating func takeUtterance() -> [Float]? {
        defer { completed = nil }
        return completed
    }

    private mutating func resetPhrase() {
        attempts = 0
        previewed = false
        quick = false
        quietFrames = 0
        voicedFrames = 0
        discarding = false
        phrase.removeAll(keepingCapacity: true)
    }
}
