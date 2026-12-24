import Foundation
import HuggingFace
import MLXLMCommon

private let maxListBytes = 16 * 1024 * 1024

public struct ModelsOnThisMac: Downloader {
    public struct NotHere: LocalizedError, Sendable {
        public let id: String
        public let reason: String
        public var errorDescription: String? {
            "\(id) is not complete on this Mac and could not be fetched: \(reason.prefix(200))"
        }
    }

    public static let wait: TimeInterval = 20
    private let hub: HubClient

    public init(cache: HubCache = .default, host: URL? = nil, wait: TimeInterval = Self.wait) {
        let settings = URLSessionConfiguration.default
        settings.timeoutIntervalForRequest = wait
        let session = URLSession(configuration: settings)
        hub =
            host.map { HubClient(session: session, host: $0, cache: cache) }
            ?? HubClient(session: session, cache: cache)
    }

    public func download(
        id: String, revision: String?, matching patterns: [String], useLatest: Bool,
        progressHandler: @Sendable @escaping (Progress) -> Void
    ) async throws -> URL {
        guard let repo = Repo.ID(rawValue: id) else {
            throw NotHere(id: id, reason: "the name is not one of a model")
        }
        func folder(asking: Bool) async throws -> URL? {
            let found = try await hub.downloadSnapshot(
                of: repo, revision: revision ?? "main", matching: patterns, localFilesOnly: !asking,
                progressHandler: { progressHandler($0) })
            return Self.isWhole(found, for: patterns) ? found : nil
        }
        if !useLatest, let held = try? await folder(asking: false) { return held }
        let fetched: URL?
        do {
            fetched = try await folder(asking: true)
        } catch {
            throw NotHere(id: id, reason: error.localizedDescription)
        }
        guard let fetched else { throw NotHere(id: id, reason: "files are missing") }
        return fetched
    }

    private static func isWhole(_ folder: URL, for patterns: [String]) -> Bool {
        func has(_ name: String) -> Bool {
            FileManager.default.fileExists(atPath: folder.appending(path: name).path)
        }
        func object(_ name: String) -> [String: Any]? {
            guard let file = try? FileHandle(forReadingFrom: folder.appending(path: name)),
                let text = try? file.read(upToCount: maxListBytes + 1), text.count <= maxListBytes
            else { return nil }
            return try? JSONSerialization.jsonObject(with: text) as? [String: Any]
        }
        guard has("config.json"), has("tokenizer.json"), let words = object("tokenizer_config.json"),
            has("chat_template.jinja") || words["chat_template"] != nil
        else { return false }
        guard patterns.contains(where: { $0.hasSuffix(".safetensors") }), !has("model.safetensors") else {
            return true
        }
        let shards = object("model.safetensors.index.json")?["weight_map"] as? [String: String] ?? [:]
        return !shards.isEmpty && Set(shards.values).allSatisfy(has)
    }
}
