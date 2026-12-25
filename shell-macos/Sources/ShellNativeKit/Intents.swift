import AppIntents
import AppKit
import Foundation
import UniformTypeIdentifiers

private let maxNoteScalars = 10_000
private let maxFileBytes = 4 * maxNoteScalars
private let maxStart = 200
private let maxSearchBytes = 480

public struct ShellNativeKitIntents: AppIntentsPackage {}

func start(of text: String?) -> String? {
    let text = (text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    return text.isEmpty || text == redacted ? nil : String(text.prefix(maxStart))
}

func answer(_ record: RecordEntity, _ start: String?) -> LocalizedStringResource {
    guard let start else { return "\(record.shown). Open StewardMem to read it." }
    return "\(record.shown): \(start)"
}

func note(_ parts: [String?], _ files: [IntentFile]) throws -> String {
    let note = try (parts.compactMap(\.self) + files.map(words))
        .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
        .filter { !$0.isEmpty }.joined(separator: "\n\n")
    guard !note.isEmpty else { throw SurfaceRefusal.empty }
    return note
}

private func words(in file: IntentFile) throws -> String {
    if let size = try file.fileURL?.resourceValues(forKeys: [.fileSizeKey]).fileSize, size > maxFileBytes {
        throw SurfaceRefusal.tooLong
    }
    guard let text = String(data: file.data, encoding: .utf8), !text.contains("\0") else {
        throw SurfaceRefusal.notText
    }
    return text
}

func appLink(record id: String) -> URL? {
    URL(string: "stewardmem://record/\(id)")
}

func appLink(search words: String) -> URL? {
    let plain = words.unicodeScalars.map { CharacterSet.controlCharacters.contains($0) ? " " : Character($0) }
    var term = String(plain).trimmingCharacters(in: .whitespacesAndNewlines)
    while term.utf8.count > maxSearchBytes { term.removeLast() }
    let kept = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~")
    guard !term.isEmpty, let query = term.addingPercentEncoding(withAllowedCharacters: kept) else { return nil }
    return URL(string: "stewardmem://recall?q=\(query)")
}

@MainActor
private func bringUp(_ link: URL?) async throws {
    guard let link else { throw SurfaceRefusal.refused }
    let settings = NSWorkspace.OpenConfiguration()
    _ = try await NSWorkspace.shared.open([link], withApplicationAt: Bundle.main.bundleURL, configuration: settings)
}

extension Surface {
    func find(_ words: String) async throws -> (record: RecordEntity, start: String?)? {
        guard let record = try await RecordQuery.records(matching: words, from: self).first else { return nil }
        return (record, start(of: await text(of: record.id)))
    }

    @discardableResult
    func save(_ note: String) async throws -> Int {
        guard note.unicodeScalars.count <= maxNoteScalars else { throw SurfaceRefusal.tooLong }
        guard let filed = try await ask("/ump/remember", ["body": ["text": note]]),
            let proposal = filed["proposal_id"] as? Int, proposal > 0
        else { throw SurfaceRefusal.refused }
        return proposal
    }
}

public struct OpenRecordIntent: OpenIntent {
    public static let title: LocalizedStringResource = "Open Record"
    public static let description = IntentDescription("Opens a record in StewardMem.")
    public static var parameterSummary: some ParameterSummary { Summary("Open \(\.$target)") }

    @available(macOS 26.0, *)
    public static var supportedModes: IntentModes { .background }

    @Parameter(title: "Record", description: "The record to open.") public var target: RecordEntity

    public init() {}

    public func perform() async throws -> some IntentResult {
        try await bringUp(appLink(record: target.id))
        return .result()
    }
}

public struct FindNoteIntent: AppIntent {
    public static let title: LocalizedStringResource = "Find Note"
    public static let description = IntentDescription("Finds a record in StewardMem by what it is about.")
    public static let authenticationPolicy: IntentAuthenticationPolicy = .requiresLocalDeviceAuthentication
    public static var parameterSummary: some ParameterSummary { Summary("Find my note about \(\.$about)") }

    @available(macOS 26.0, *)
    public static var supportedModes: IntentModes { .background }

    @Parameter(
        title: "About", description: "What the note is about, in a few words.",
        requestValueDialog: "What is the note about?")
    public var about: String

    public init() {}

    public func perform() async throws -> some IntentResult & ReturnsValue<RecordEntity?> & ProvidesDialog {
        guard let found = try await Surface.ready().find(about) else {
            return .result(value: nil, dialog: "There is no note about that in StewardMem.")
        }
        return .result(value: found.record, dialog: IntentDialog(answer(found.record, found.start)))
    }
}

public struct SaveNoteIntent: AppIntent {
    public static let title: LocalizedStringResource = "Save Note"
    public static let description = IntentDescription("Saves text, a link or a text file to StewardMem for your review.")
    public static let authenticationPolicy: IntentAuthenticationPolicy = .requiresLocalDeviceAuthentication
    public static var parameterSummary: some ParameterSummary {
        Summary("Save \(\.$text) to StewardMem") {
            \.$url
            \.$file
        }
    }

    @available(macOS 26.0, *)
    public static var supportedModes: IntentModes { .background }

    @Parameter(
        title: "Text", description: "The words to save, as one note.",
        requestValueDialog: "What do you want to save?")
    public var text: String
    @Parameter(title: "Link", description: "A web address to keep with the text.") public var url: URL?
    @Parameter(
        title: "Text File", description: "A plain text file whose words are added to the note.",
        supportedContentTypes: [.text])
    public var file: IntentFile?

    public init() {}

    public func perform() async throws -> some IntentResult & ProvidesDialog {
        try await Surface.ready().save(note([text, url?.absoluteString], file.map { [$0] } ?? []))
        return .result(dialog: "Saved for your review.")
    }
}

#if !SHELL_NATIVE_KIT_STUB
@available(macOS 27.3, *)
extension FindNoteIntent: ToolIntent {}

@available(macOS 27.3, *)
extension SaveNoteIntent: ToolIntent {}

@available(macOS 27.0, *)
@AppIntent(schema: .system.searchInApp)
public struct SearchInAppIntent: ShowInAppSearchResultsIntent {
    public static let searchScopes: [StringSearchScope] = [.general]

    public var criteria: StringSearchCriteria

    public init() {}

    public func perform() async throws -> some IntentResult {
        try await bringUp(appLink(search: criteria.term))
        return .result()
    }
}
#endif
