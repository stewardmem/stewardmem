// TalkCore: the parts of Talk's listener that need no microphone, so they
// can be tested on their own. When an utterance is over, what text it is,
// and the one-line JSON events the app reads.

import Foundation

/// When to stop listening. Times are seconds of AUDIO, not of the wall
/// clock: the same rule holds for a microphone and for a file read faster
/// than real time.
public struct Ending: Sendable, Equatable {
    /// Silence after speech that ends the utterance.
    public var pause: Double
    /// Audio with no speech at all before giving up.
    public var waitForSpeech: Double
    /// The longest utterance taken.
    public var longest: Double

    public init(pause: Double = 1.2, waitForSpeech: Double = 10, longest: Double = 60) {
        self.pause = pause
        self.waitForSpeech = waitForSpeech
        self.longest = longest
    }

    public enum Verdict: Sendable, Equatable {
        case keepListening
        /// Speech was heard and has stopped: finalize through this time.
        case spoken(through: Double)
        case noSpeech
    }

    /// - Parameters:
    ///   - lastSpeech: where the last stretch of speech ended, if any.
    ///   - heardUntil: how far into the audio the listener has got.
    public func verdict(lastSpeech: Double?, heardUntil: Double) -> Verdict {
        guard let lastSpeech else {
            return heardUntil >= waitForSpeech ? .noSpeech : .keepListening
        }
        if heardUntil - lastSpeech >= pause || heardUntil >= longest {
            return .spoken(through: min(heardUntil, lastSpeech + pause))
        }
        return .keepListening
    }
}

/// The words heard so far: finalized pieces plus the newest guess, each
/// placed by where it starts in the audio, so words after the end are left
/// out even when the analyzer has read past it.
public struct Transcript: Sendable, Equatable {
    private var settled: [(start: Double, text: String)] = []
    private var guess: (start: Double, text: String)?

    public init() {}

    public mutating func take(_ text: String, start: Double, final: Bool) {
        if final {
            settled.removeAll { $0.start == start }
            settled.append((start, text))
            settled.sort { $0.start < $1.start }
            guess = nil
        } else {
            guess = (start, text)
        }
    }

    /// The text up to (not including) audio that starts at `before`.
    public func text(before: Double = .infinity) -> String {
        var pieces = settled.filter { $0.start < before }.map(\.text)
        if let guess, guess.start < before { pieces.append(guess.text) }
        var text = ""
        for piece in pieces.map({ $0.trimmingCharacters(in: .whitespacesAndNewlines) }) where !piece.isEmpty {
            // A piece that is only closing punctuation joins the word before it.
            let joins = text.isEmpty || piece.first.map { ".,?!;:…)".contains($0) } == true
            text += (joins ? "" : " ") + piece
        }
        return text
    }

    public static func == (a: Transcript, b: Transcript) -> Bool {
        a.text() == b.text()
    }
}

/// The events on stdout, one JSON object per line with sorted keys.
public enum Event: Sendable, Equatable {
    case status(String)
    case installing(Double)
    case listening
    case partial(String)
    case final(String)
    case error(code: String, detail: String)

    public var line: String {
        let object: [String: Any]
        switch self {
        case .status(let status): object = ["event": "status", "status": status]
        case .installing(let fraction):
            object = ["event": "installing", "percent": Int((min(max(fraction, 0), 1) * 100).rounded())]
        case .listening: object = ["event": "listening"]
        case .partial(let text): object = ["event": "partial", "text": text]
        case .final(let text): object = ["event": "final", "text": text]
        case .error(let code, let detail): object = ["event": "error", "code": code, "detail": detail]
        }
        let data = (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])) ?? Data()
        return String(decoding: data, as: UTF8.self)
    }
}
