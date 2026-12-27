#if canImport(FoundationModels)
import AppleFMProbe
import Foundation
import FoundationModels
import NaturalLanguage

@available(macOS 26.0, *)
@Generable
private struct RecordTopics {
    @Guide(description: "The most important topics of the note.", .maximumCount(5))
    let topics: [String]
}

struct TopicsRequest: Sendable {
    static let maxTopics = 5
    static let maxTextBytes = 16 * 1024

    let text: String
    let limit: Int

    init(_ object: [String: Any]) throws {
        guard object["tier"] as? String == "on_device" else {
            throw BridgeError.badRequest("a tag runs on the on_device tier only")
        }
        guard let limit = object["limit"] as? Int, (1...Self.maxTopics).contains(limit) else {
            throw BridgeError.badRequest("limit must be 1 to \(Self.maxTopics)")
        }
        guard let text = object["text"] as? String, text.utf8.count <= Self.maxTextBytes,
            !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else {
            throw BridgeError.badRequest("text must be 1 to \(Self.maxTextBytes) bytes")
        }
        self.text = text
        self.limit = limit
    }

    private static func language(of text: String) -> String {
        NLLanguageRecognizer.dominantLanguage(for: text)
            .flatMap { Locale(identifier: "en").localizedString(forLanguageCode: $0.rawValue) }
            ?? "the language of the note"
    }

    @available(macOS 26.0, *)
    func answer() async throws -> [String] {
        let model = SystemLanguageModel(useCase: .contentTagging)
        guard case .available = model.availability else {
            throw BridgeError.topicsUnavailable("the on-device model is not available")
        }
        let told: [String]
        do {
            told = try await LanguageModelSession(
                model: model, instructions: "Write every topic in \(Self.language(of: text))."
            )
            .respond(to: text, generating: RecordTopics.self).content.topics
        } catch {
            let seen = error as NSError
            let place = "\(seen.domain) \(seen.code)"
            guard let named = TagFailure(error) else { throw BridgeError.topicsUnavailable(place) }
            throw BridgeError.topicsRefused(named, place)
        }
        guard !told.isEmpty else { throw BridgeError.topicsUnavailable("no topics") }
        return Array(told.prefix(limit))
    }
}
#endif
