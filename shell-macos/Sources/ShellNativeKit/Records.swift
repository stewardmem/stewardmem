import AppIntents
import CoreSpotlight
import Foundation

private let maxAsked = 64
private let maxFound = 20
private let maxQueryCharacters = 1_000
private let maxTopics = 5
private let maxTextBytes = 16 * 1024

private let persons = ["loopback", "stewardmem-surface"]

private func isRow(_ id: String) -> Bool {
    Int(id).map { $0 > 0 && String($0) == id } ?? false
}

extension EntityProperty where Value.ValueType == String {
    convenience init(title: LocalizedStringResource, description _: LocalizedStringResource) {
        self.init(title: title)
    }
}

extension EntityProperty where Value.ValueType == Date {
    convenience init(title: LocalizedStringResource, description _: LocalizedStringResource) {
        self.init(title: title)
    }
}

public struct RecordEntity: IndexedEntity {
    public static let typeDisplayRepresentation = TypeDisplayRepresentation(name: "StewardMem Record")
    public static let defaultQuery = RecordQuery()

    @available(macOS 27.3, *)
    public static var authenticationPolicy: IntentAuthenticationPolicy { .requiresLocalDeviceAuthentication }

    public let id: String
    let isPersons: Bool
    @Property(title: "Title", description: "What the record is called.") public var title: String
    @Property(title: "Topics", description: "Up to five words for what the record is about.")
    public var topics: [String]
    @Property(title: "Date", description: "The day the record is about, or the day it was saved.")
    public var observed: Date?
    @Property(title: "Text", description: "The start of the text, when Spotlight may search it.")
    public var excerpt: String?

    public var displayRepresentation: DisplayRepresentation {
        DisplayRepresentation(title: shown)
    }

    var name: String { title.isEmpty ? topics.joined(separator: ", ") : title }

    var shown: LocalizedStringResource { name.isEmpty ? "Untitled" : "\(name)" }

    init?(_ answer: [String: Any]) {
        guard let card = answer["card"] as? [String: Any], let row = card["id"] as? Int, row > 0,
            let record = answer["record"] as? [String: Any]
        else { return nil }
        let structured = (record["body"] as? [String: Any])?["structured"] as? [String: Any]
        let time = record["time"] as? [String: Any]
        let owner = (record["scope"] as? [String: Any])?["owner"] as? String
        self.init(
            id: String(row), title: structured?["title"] as? String ?? "",
            topics: card["topics"] as? [String] ?? [],
            dates: ["observed", "created"].compactMap { time?[$0] as? String }, excerpt: nil,
            isPersons: owner.map(persons.contains) == true && record["untrusted"] as? Bool != true)
    }

    init(unread id: String) {
        self.init(id: id, title: "", topics: [], dates: [], excerpt: nil, isPersons: false)
    }

    init?(indexed told: [String: Any]) {
        guard let id = told["id"] as? String, isRow(id), let title = told["title"] as? String,
            let topics = told["topics"] as? [String], topics.count <= maxTopics
        else { return nil }
        let text = told["text"] as? String
        guard (text?.utf8.count ?? 0) <= maxTextBytes else { return nil }
        self.init(
            id: id, title: title, topics: topics,
            dates: [told["date"] as? String].compactMap(\.self), excerpt: text, isPersons: false)
    }

    private init(
        id: String, title: String, topics: [String], dates: [String], excerpt: String?, isPersons: Bool
    ) {
        let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
        self.id = id
        self.isPersons = isPersons
        self.title = title == "untitled" ? "" : title
        self.topics = topics
        observed = dates.lazy.compactMap { try? Date($0, strategy: .iso8601) }.first
        self.excerpt = excerpt
    }
}

public struct RecordQuery: EntityStringQuery {
    public init() {}

    public func entities(for identifiers: [String]) async throws -> [RecordEntity] {
        do {
            return try await Self.records(identifiers, from: Surface.ready())
        } catch let refusal as SurfaceRefusal where refusal == .off {
            return identifiers.prefix(maxAsked).filter(isRow).map(RecordEntity.init(unread:))
        }
    }

    public func entities(matching string: String) async throws -> [RecordEntity] {
        try await Self.records(matching: string, from: Surface.ready())
    }

    public func suggestedEntities() async throws -> [RecordEntity] {
        try await Self.suggested(SpotlightIndex(), from: Surface.ready())
    }

    static func suggested(_ index: some RecordIndex, from kernel: Surface) async throws -> [RecordEntity] {
        try await records(index.newest(), from: kernel)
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
