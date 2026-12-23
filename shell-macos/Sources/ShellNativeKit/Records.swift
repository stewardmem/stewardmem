import AppIntents
import CoreSpotlight
import Foundation

private let maxAsked = 64
private let maxFound = 20
private let maxQueryCharacters = 1_000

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
        let title = (structured?["title"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let time = record["time"] as? [String: Any]
        id = String(row)
        self.title = title == "untitled" ? "" : title
        topics = card["topics"] as? [String] ?? []
        observed = ["observed", "created"].lazy
            .compactMap { time?[$0] as? String }
            .compactMap { try? Date($0, strategy: .iso8601) }
            .first
        excerpt = nil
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
            guard let row = Int(id), row > 0, String(row) == id,
                let answer = try await kernel.ask("/ump/memory/\(row)"),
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
        return (answer?["results"] as? [[String: Any]] ?? []).compactMap(RecordEntity.init)
    }
}
