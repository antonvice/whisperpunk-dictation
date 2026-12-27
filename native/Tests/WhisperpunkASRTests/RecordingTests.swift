import AVFoundation
import XCTest
@testable import WhisperpunkASR

final class RecordingTests: XCTestCase {
    private func buffer(_ samples: [Float], rate: Double = 16_000) -> AVAudioPCMBuffer {
        let format = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 1)!
        let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(samples.count))!
        buffer.frameLength = AVAudioFrameCount(samples.count)
        for (index, sample) in samples.enumerated() { buffer.floatChannelData![0][index] = sample }
        return buffer
    }
    func testReadinessRetainsTheFirstAudioFrames() {
        let audio = RecorderAudio(rate: 16_000)
        XCTAssertFalse(audio.status().ready)
        audio.begin()
        audio.append(buffer([0.25, -0.5, 0.75]))
        XCTAssertTrue(audio.status().ready)
        XCTAssertEqual(audio.snapshot().pcm, [0.25, -0.5, 0.75])
        XCTAssertEqual(audio.snapshot().pcm.first, 0.25)
    }
    func testASecondHoldCannotContainAudioFromThePreviousHold() {
        let audio = RecorderAudio(rate: 16_000)
        audio.begin()
        audio.append(buffer([0.25, -0.5]))
        audio.clear()
        XCTAssertFalse(audio.status().ready)
        XCTAssertEqual(audio.status().level, 0)
        XCTAssertTrue(audio.snapshot().pcm.isEmpty)
        audio.begin()
        audio.append(buffer([0.75, 1]))
        XCTAssertEqual(audio.snapshot().pcm, [0.75, 1])
    }
    func testClearingATakeCannotHideAnInvalidAudioRoute() {
        let audio = RecorderAudio(rate: 16_000)
        audio.begin()
        audio.append(buffer([1], rate: 48_000))
        XCTAssertNotNil(audio.status().error)
        audio.clear()
        XCTAssertNotNil(audio.status().error)
        XCTAssertFalse(audio.status().ready)
    }
    func testConfigurationNotificationLeavesValidInputAndOpeningFramesIntact() {
        let audio = RecorderAudio(rate: 16_000)
        audio.begin()
        audio.noteConfigurationChange()
        audio.noteConfigurationChange()
        XCTAssertTrue(audio.takeConfigurationChange())
        XCTAssertFalse(audio.takeConfigurationChange())
        XCTAssertNil(audio.status().error)
        XCTAssertFalse(audio.status().ready)

        audio.append(buffer([0.25, -0.5]))
        audio.noteConfigurationChange()
        XCTAssertTrue(audio.takeConfigurationChange())
        audio.append(buffer([0.75]))
        XCTAssertTrue(audio.status().ready)
        XCTAssertNil(audio.status().error)
        XCTAssertEqual(audio.snapshot().pcm, [0.25, -0.5, 0.75])
    }
    func testStandbyAndLateCallbacksAfterPauseCannotRetainAudio() {
        let audio = RecorderAudio(rate: 16_000)
        audio.append(buffer([1]))
        XCTAssertTrue(audio.snapshot().pcm.isEmpty)
        audio.begin()
        audio.append(buffer([0.25]))
        audio.pause()
        audio.append(buffer([0.75]))
        XCTAssertEqual(audio.snapshot().pcm, [0.25])
        audio.clear()
        audio.append(buffer([1]))
        XCTAssertTrue(audio.snapshot().pcm.isEmpty)
    }

    func testHandsFreeFindsTwoSeparatePhrasesAndKeepsOpeningSpeech() {
        let audio = RecorderAudio(rate: 16_000)
        audio.begin(handsFree: true)
        let quiet = buffer(Array(repeating: 0, count: 1600))
        let voice = buffer(Array(repeating: 0.009, count: 1600))
        for _ in 0..<12 { audio.append(quiet) }
        XCTAssertTrue(audio.status().ready)
        XCTAssertNil(audio.takeUtterance())
        for _ in 0..<2 {
            for _ in 0..<4 { audio.append(voice) }
            XCTAssertGreaterThan(audio.status().level, 0.008)
            XCTAssertNil(audio.takeUtterance())
            for _ in 0..<11 { audio.append(quiet) }
            let result = audio.takeUtterance()
            let utterance = result?.0 ?? []
            XCTAssertEqual(result?.1 ?? 0, ProcessInfo.processInfo.systemUptime, accuracy: 0.25)
            XCTAssertEqual(utterance.filter { $0 == 0.009 }.count, 6400)
            XCTAssertLessThan(utterance.count, 32_000)
            XCTAssertEqual(Array(utterance.suffix(11_200)), Array(repeating: Float(0), count: 11_200))
            XCTAssertNil(audio.takeUtterance())
        }
        XCTAssertTrue(audio.snapshot().pcm.isEmpty)
        audio.clear()
        audio.append(voice)
        XCTAssertFalse(audio.status().ready)
    }

    func testLiveStaysReadyAcrossLongSilences() {
        let audio = RecorderAudio(rate: 16_000)
        audio.begin(handsFree: true)
        let quiet = buffer(Array(repeating: 0, count: 1600))
        let voice = buffer(Array(repeating: 0.04, count: 1600))
        for _ in 0..<3 {
            for _ in 0..<120 { audio.append(quiet) }
            XCTAssertTrue(audio.status().ready)
            XCTAssertFalse(audio.status().speaking)
            audio.append(voice)
            XCTAssertFalse(audio.status().speaking)
            for _ in 0..<3 { audio.append(voice) }
            XCTAssertTrue(audio.status().speaking)
            for _ in 0..<11 { audio.append(quiet) }
            XCTAssertFalse(audio.status().speaking)
            XCTAssertNotNil(audio.takeUtterance())
            XCTAssertNil(audio.takeUtterance())
        }
    }

    func testEarlyCommandAndResumedSpeech() {
        let speech = Array(repeating: Float(0.04), count: 320)
        let quiet = Array(repeating: Float(0), count: 320)
        var vad = AmbientSpeech(rate: 16_000)
        for _ in 0..<25 { vad.append(speech) }
        for _ in 0..<8 { vad.append(quiet) }
        let first = vad.preview()!
        XCTAssertEqual(first.0.count, 19200)
        vad.confirm(first.1)
        for _ in 0..<7 { vad.append(quiet) }
        XCTAssertNil(vad.takeUtterance())
        vad.append(quiet)
        XCTAssertEqual(vad.takeUtterance(), first.0)
        for _ in 0..<25 { vad.append(speech) }
        for _ in 0..<8 { vad.append(quiet) }
        let old = vad.preview()!
        for _ in 0..<750 { vad.append(speech) }
        vad.confirm(old.1)
        for _ in 0..<40 { vad.append(quiet) }
        XCTAssertNil(vad.takeUtterance())
        for _ in 0..<15 { vad.append(quiet) }
        XCTAssertEqual(vad.takeUtterance()?.filter { $0 > 0 }.count, 775 * 320)
    }

    func testShortPhraseWithoutQuickConfirmationKeepsNormalPause() {
        var vad = AmbientSpeech(rate: 48_000)
        let speech = Array(repeating: Float(0.04), count: 960)
        let quiet = Array(repeating: Float(0), count: 960)
        for _ in 0..<36 { vad.append(speech) }
        for _ in 0..<8 { vad.append(quiet) }
        let snapshot = vad.preview()!
        XCTAssertNil(vad.preview())
        vad.confirm(snapshot.1 - 1)
        for _ in 0..<26 { vad.append(quiet) }
        XCTAssertNil(vad.takeUtterance())
        vad.append(quiet)
        XCTAssertEqual(vad.takeUtterance(), snapshot.0)
    }

    func testHandsFreeDiscardsNoiseBurstsAndOverlongSpeech() {
        var turns = AmbientSpeech(rate: 16_000)
        let quiet = Array(repeating: Float(0), count: 1600)
        let voice = Array(repeating: Float(0.04), count: 1600)
        turns.append(voice)
        for _ in 0..<11 { turns.append(quiet) }
        XCTAssertNil(turns.takeUtterance())
        for _ in 0..<340 { turns.append(voice) }
        XCTAssertTrue(turns.takeOverflow())
        XCTAssertFalse(turns.takeOverflow())
        for _ in 0..<11 { turns.append(quiet) }
        XCTAssertNil(turns.takeUtterance())
        for _ in 0..<3 { turns.append(voice) }
        for _ in 0..<11 { turns.append(quiet) }
        XCTAssertNotNil(turns.takeUtterance())
    }
}
