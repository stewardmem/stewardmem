import AppIntents
import CoreSpotlight
import Foundation

private let maxAsked = 64
private let maxFound = 20
private let maxQueryCharacters = 1_000
private let maxTopics = 5
private let maxTextBytes = 16 * 1024

private func isRow(_ id: String) -> Bool {
    Int(id).map { $0 > 0 && String($0) == id } ?? false
}

public struct RecordEntity: IndexedEntity {
    public static let typeDisplayRepresentation = TypeDisplayRepresentation(name: "Record")
    public static let defaultQuery = RecordQuery()

    public let id: String
    @Property(title: "Title") public var title: String
    @Property(title: "Topics") public var topics: [String]
    @Property(title: "Date") public var observed: Date?
    @Property(title: "Text") public var excerpt: String?

    public var displayRepresentation: DisplayRepresentation {
        let shown = title.isEmpty ? topics.joined(separator: ", ") : title
        return shown.isEmpty ? DisplayRepresentation(title: "Untitled") : DisplayRepresentation(title: "\(shown)")
    }

    init?(_ answer: [String: Any]) {
        guard let card = answer["card"] as? [String: Any], let row = card["id"] as? Int, row > 0,
            let record = answer["record"] as? [String: Any]
        else { return nil }
        let structured = (record["body"] as? [String: Any])?["structured"] as? [String: Any]
        let time = record["time"] as? [String: Any]
        self.init(
            id: String(row), title: structured?["title"] as? String ?? "",
            topics: card["topics"] as? [String] ?? [],
            dates: ["observed", "created"].compactMap { time?[$0] as? String }, excerpt: nil)
    }

    init?(indexed told: [String: Any]) {
        guard let id = told["id"] as? String, isRow(id), let title = told["title"] as? String,
            let topics = told["topics"] as? [String], topics.count <= maxTopics
        else { return nil }
        let text = told["text"] as? String
        guard (text?.utf8.count ?? 0) <= maxTextBytes else { return nil }
        self.init(
            id: id, title: title, topics: topics,
            dates: [told["date"] as? String].compactMap(\.self), excerpt: text)
    }

    private init(id: String, title: String, topics: [String], dates: [String], excerpt: String?) {
        let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
        self.id = id
        self.title = title == "untitled" ? "" : title
        self.topics = topics
        observed = dates.lazy.compactMap { try? Date($0, strategy: .iso8601) }.first
        self.excerpt = excerpt
    }
}

public struct RecordQuery: EntityStringQuery {
    public init() {}

    public func entities(for identifiers: [String]) async throws -> [RecordEntity] {
        try await Self.records(identifiers, from: Surface.held())
    }

    public func entities(matching string: String) async throws -> [RecordEntity] {
        try await Self.records(matching: string, from: Surface.held())
    }

    static func records(_ ids: [String], from kernel: Surface) async throws -> [RecordEntity] {
        var found: [RecordEntity] = []
        for id in ids.prefix(maxAsked) {
            guard isRow(id), let answer = try await kernel.ask("/ump/memory/\(id)"),
                let entity = RecordEntity(answer)
            else { continue }
            found.append(entity)
        }
        return found
    }

    static func records(matching words: String, from kernel: Surface) async throws -> [RecordEntity] {
        let query = String(words.trimmingCharacters(in: .whitespacesAndNewlines).prefix(maxQueryCharacters))
        guard !query.isEmpty else { return [] }
        let answer = try await kernel.ask("/ump/recall", ["query": query, "limit": maxFound])
        return (answer?["results"] as? [[String: Any]] ?? []).compactMap { RecordEntity($0) }
    }
}
