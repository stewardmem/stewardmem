import AppIntents
import Foundation
import GeoToolbox

@available(macOS 26.0, *)
@AppEntity(schema: .journal.entry)
public struct JournalRecordEntity {
    public static let defaultQuery = JournalRecordQuery()

    @available(macOS 27.3, *)
    public static var authenticationPolicy: IntentAuthenticationPolicy { .requiresLocalDeviceAuthentication }

    public let id: String
    public var title: String?
    public var message: AttributedString?
    public var mediaItems: [IntentFile]
    public var entryDate: Date?
    public var location: PlaceDescriptor?

    public var displayRepresentation: DisplayRepresentation {
        guard let title, !title.isEmpty else { return DisplayRepresentation(title: "Untitled") }
        return DisplayRepresentation(title: "\(title)")
    }

    init(id: String, title: String?, message: AttributedString?, date: Date?) {
        self.id = id
        self.title = title
        self.message = message
        mediaItems = []
        entryDate = date
        location = nil
    }

    init?(_ record: RecordEntity) {
        guard record.isPersons, let date = record.observed else { return nil }
        self.init(id: record.id, title: record.name, message: nil, date: date)
    }
}

@available(macOS 26.0, *)
public struct JournalRecordQuery: EntityStringQuery {
    public init() {}

    public func entities(for identifiers: [String]) async throws -> [JournalRecordEntity] {
        Self.notes(try await RecordQuery().entities(for: identifiers))
    }

    public func entities(matching string: String) async throws -> [JournalRecordEntity] {
        Self.notes(try await RecordQuery().entities(matching: string))
    }

    static func notes(_ records: [RecordEntity]) -> [JournalRecordEntity] {
        records.compactMap(JournalRecordEntity.init)
    }
}

@available(macOS 26.0, *)
extension Surface {
    func file(
        _ message: AttributedString, title: String?, date: Date?, place: PlaceDescriptor?, files: [IntentFile]
    ) async throws -> JournalRecordEntity {
        let spot = place.flatMap { $0.commonName ?? $0.address }
        let said = try note([title, String(message.characters), spot], files)
        let day = date?.formatted(Date.ISO8601FormatStyle(timeZone: .current).year().month().day())
        let proposal = try await save(note([day, said], []))
        return JournalRecordEntity(id: "proposal-\(proposal)", title: title, message: message, date: date)
    }
}

@available(macOS 26.0, *)
@AppIntent(schema: .journal.createEntry)
public struct AddJournalRecordIntent {
    public static let authenticationPolicy: IntentAuthenticationPolicy = .requiresLocalDeviceAuthentication
    public static var supportedModes: IntentModes { .background }

    public var message: AttributedString
    public var title: String?
    public var entryDate: Date?
    public var location: PlaceDescriptor?
    public var mediaItems: [IntentFile]

    public init() {}

    public func perform() async throws -> some ReturnsValue<JournalRecordEntity> {
        let filed = try await Surface.ready().file(
            message, title: title, date: entryDate, place: location, files: mediaItems)
        return .result(value: filed)
    }
}
