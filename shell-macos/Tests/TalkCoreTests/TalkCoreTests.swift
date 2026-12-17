// TalkCore: when an utterance ends, which words it holds, and the event
// lines the app reads.
import Foundation
import Testing
import TalkCore

@Suite struct EndingTests {
    let ending = Ending(pause: 1.2, waitForSpeech: 10, longest: 60)

    @Test func silence_before_any_speech_waits_then_gives_up() {
        #expect(ending.verdict(lastSpeech: nil, heardUntil: 3) == .keepListening)
        #expect(ending.verdict(lastSpeech: nil, heardUntil: 10) == .noSpeech)
    }

    @Test func a_pause_after_speech_ends_the_utterance_at_the_pause() {
        #expect(ending.verdict(lastSpeech: 2.0, heardUntil: 2.5) == .keepListening)
        #expect(ending.verdict(lastSpeech: 2.0, heardUntil: 3.2) == .spoken(through: 3.2))
        // Audio read far past the pause (a file) still ends at the pause.
        #expect(ending.verdict(lastSpeech: 2.0, heardUntil: 9) == .spoken(through: 3.2))
    }

    @Test func the_longest_utterance_is_cut() {
        #expect(ending.verdict(lastSpeech: 59.9, heardUntil: 60) == .spoken(through: 60))
    }
}

@Suite struct TranscriptTests {
    @Test func final_pieces_replace_their_guesses_in_audio_order() {
        var words = Transcript()
        words.take("Hello wor", start: 0, final: false)
        #expect(words.text() == "Hello wor")
        words.take("Hello world.", start: 0, final: true)
        words.take("How are", start: 1.5, final: false)
        #expect(words.text() == "Hello world. How are")
        words.take("How are you?", start: 1.5, final: true)
        #expect(words.text() == "Hello world. How are you?")
    }

    @Test func punctuation_joins_the_word_before_it() {
        var words = Transcript()
        words.take("What about coffee", start: 0, final: true)
        words.take("?", start: 2.1, final: true)
        #expect(words.text() == "What about coffee?")
    }

    @Test func words_after_the_end_are_left_out() {
        var words = Transcript()
        words.take("First.", start: 0, final: true)
        words.take("After the pause.", start: 4, final: true)
        #expect(words.text(before: 3.2) == "First.")
    }
}

@Suite struct EventTests {
    @Test func each_event_is_one_sorted_json_line() {
        #expect(Event.listening.line == #"{"event":"listening"}"#)
        #expect(Event.partial("Hi \"you\"").line == #"{"event":"partial","text":"Hi \"you\""}"#)
        #expect(Event.installing(0.4567).line == #"{"event":"installing","percent":46}"#)
        #expect(Event.installing(1.2).line == #"{"event":"installing","percent":100}"#)
        #expect(
            Event.error(code: "no_speech", detail: "").line
                == #"{"code":"no_speech","detail":"","event":"error"}"#)
        #expect(!Event.final("a\nb").line.contains("\n"))
    }
}
