// shell-talk: Talk's listener. On-device speech to text through Apple's
// Speech framework (SpeechAnalyzer with DictationTranscriber and
// SpeechDetector), one utterance per run.
//
//   shell-talk status --locale <tag>               is the language ready here?
//   shell-talk listen --locale <tag> [--file <audio>]
//
// Events on stdout, one JSON object per line (TalkCore.Event):
//   {"event":"status","status":"installed|supported|downloading|unsupported"}
//   {"event":"installing","percent":42}      the language model downloads, once
//   {"event":"listening"}                    the microphone is open
//   {"event":"partial","text":"…"}            what has been heard so far
//   {"event":"final","text":"…"}              the utterance, after a pause; exit 0
//   {"event":"error","code":"…","detail":"…"} exit 1; codes: unsupported_os,
//     usage, locale_unsupported, model_unavailable, microphone_denied,
//     no_microphone, no_speech, failed
//
// Closing stdin ends the run at once with no final: the app stopped Talk or
// quit. `--file` reads an audio file through the same path instead of the
// microphone; the tests use it, so the microphone is never switched on there.
//
// On-device: recognition runs on this Mac. The only network is the system's
// own one-time download of the language model through AssetInventory.

import AVFoundation
import CoreMedia
import Foundation
import Speech
import TalkCore

final class Output: @unchecked Sendable {
    private let lock = NSLock()

    func send(_ event: Event) {
        lock.lock()
        defer { lock.unlock() }
        FileHandle.standardOutput.write(Data((event.line + "\n").utf8))
    }

    func fail(_ code: String, _ detail: String = "") -> Never {
        send(.error(code: code, detail: detail))
        exit(1)
    }
}

let output = Output()

/// What the analyzer has reported, in audio seconds.
actor Hearing {
    var transcript = Transcript()
    var lastSpeech: Double?
    var heardUntil = 0.0
    var inputEnded = false

    func words(_ text: String, start: Double, final: Bool) -> String {
        transcript.take(text, start: start, final: final)
        return transcript.text()
    }

    func detected(speech: Bool, start: Double, end: Double) {
        if speech { lastSpeech = max(lastSpeech ?? 0, end) }
        heardUntil = max(heardUntil, end)
    }

    func reached(_ seconds: Double) { heardUntil = max(heardUntil, seconds) }
    func ended() { inputEnded = true }
}

func seconds(_ time: CMTime) -> Double {
    time.isNumeric ? time.seconds : 0
}

func argument(_ name: String) -> String? {
    let args = CommandLine.arguments
    guard let at = args.firstIndex(of: name), at + 1 < args.count else { return nil }
    return args[at + 1]
}

/// Ends the process when stdin closes: the app is done with this run.
func exitWhenStdinCloses() {
    Thread.detachNewThread {
        while true {
            let data = FileHandle.standardInput.availableData
            if data.isEmpty { exit(0) }
        }
    }
}

@available(macOS 27, *)
func modules(for tag: String) async -> (DictationTranscriber, SpeechDetector) {
    guard let locale = await DictationTranscriber.supportedLocale(equivalentTo: Locale(identifier: tag)) else {
        output.fail("locale_unsupported", tag)
    }
    let transcriber = DictationTranscriber(locale: locale, preset: .progressiveShortDictation)
    let detector = SpeechDetector(detectionOptions: .init(sensitivityLevel: .medium), reportResults: true)
    return (transcriber, detector)
}

@available(macOS 27, *)
func status(_ tag: String) async {
    let (transcriber, _) = await modules(for: tag)
    let status = await AssetInventory.status(forModules: [transcriber])
    let word: String
    switch status {
    case .installed: word = "installed"
    case .downloading: word = "downloading"
    case .supported: word = "supported"
    default: word = "unsupported"
    }
    output.send(.status(word))
}

@available(macOS 27, *)
func install(_ modules: [any SpeechModule], locale: Locale) async {
    guard await AssetInventory.status(forModules: modules) != .installed else { return }
    do {
        _ = try? await AssetInventory.reserve(locale: locale)
        guard let request = try await AssetInventory.assetInstallationRequest(supporting: modules) else { return }
        let progress = request.progress
        let report = Task {
            while !Task.isCancelled {
                output.send(.installing(progress.fractionCompleted))
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
        defer { report.cancel() }
        try await request.downloadAndInstall()
    } catch {
        output.fail("model_unavailable", String(describing: error))
    }
}

@available(macOS 27, *)
func listen(_ tag: String, file: String?) async {
    let (transcriber, detector) = await modules(for: tag)
    let all: [any SpeechModule] = [transcriber, detector]
    await install(all, locale: transcriber.selectedLocales.first ?? Locale(identifier: tag))

    let hearing = Hearing()
    let analyzer = SpeechAnalyzer(modules: all)
    var capture: AVCaptureSession?
    do {
        if let file {
            let asset = AVURLAsset(url: URL(fileURLWithPath: file))
            let provider = try await AssetInputSequenceProvider.provider(from: asset, compatibleWith: all)
            try await analyzer.start(inputSequence: provider.analyzerInputs)
            Task {
                try? await analyzer.finalizeAndFinishThroughEndOfInput()
                await hearing.ended()
            }
        } else {
            guard await AVCaptureDevice.requestAccess(for: .audio) else { output.fail("microphone_denied") }
            guard let device = AVCaptureDevice.default(for: .audio) else { output.fail("no_microphone") }
            let provider = try await CaptureInputSequenceProvider.providerWithSession(
                from: device, compatibleWith: all)
            capture = provider.captureSession
            if !provider.captureSession.isRunning { provider.captureSession.startRunning() }
            try await analyzer.start(inputSequence: provider.analyzerInputs)
        }
    } catch {
        output.fail("failed", String(describing: error))
    }
    output.send(.listening)

    let words = Task {
        do {
            for try await result in transcriber.results {
                let text = String(result.text.characters)
                let start = seconds(result.range.start)
                await hearing.reached(seconds(result.range.end))
                output.send(.partial(await hearing.words(text, start: start, final: result.isFinal)))
            }
        } catch {}
    }
    let ears = Task {
        do {
            for try await result in detector.results {
                await hearing.detected(
                    speech: result.speechDetected,
                    start: seconds(result.range.start),
                    end: seconds(result.range.end))
            }
        } catch {}
    }

    let ending = Ending()
    let startedAt = Date()
    // How far into the audio the utterance runs; everything heard when the
    // input itself ended.
    var through: Double?
    while through == nil {
        try? await Task.sleep(for: .milliseconds(100))
        let lastSpeech = await hearing.lastSpeech
        let heardUntil = await hearing.heardUntil
        switch ending.verdict(lastSpeech: lastSpeech, heardUntil: heardUntil) {
        case .spoken(let end): through = end
        case .noSpeech:
            capture?.stopRunning()
            await analyzer.cancelAndFinishNow()
            output.fail("no_speech")
        case .keepListening:
            // A file that ends before a pause still ends; so does a
            // microphone left open far past the longest utterance.
            if await hearing.inputEnded {
                through = .infinity
            } else if Date().timeIntervalSince(startedAt) > ending.longest + 5 {
                through = heardUntil
            }
        }
    }

    capture?.stopRunning()
    let end = through ?? 0
    if end.isFinite {
        try? await analyzer.finalize(through: CMTime(seconds: end, preferredTimescale: 600))
    }
    await analyzer.cancelAndFinishNow()
    _ = await words.result
    ears.cancel()
    let text = await hearing.transcript.text(before: end)
    if text.isEmpty { output.fail("no_speech") }
    output.send(.final(text))
    exit(0)
}

let command = CommandLine.arguments.dropFirst().first
let tag = argument("--locale") ?? Locale.current.identifier
if #available(macOS 27, *) {
    switch command {
    case "status":
        await status(tag)
    case "listen":
        exitWhenStdinCloses()
        await listen(tag, file: argument("--file"))
    default:
        output.fail("usage", "shell-talk status|listen --locale <tag> [--file <audio>]")
    }
} else {
    output.fail("unsupported_os", ProcessInfo.processInfo.operatingSystemVersionString)
}
