import Foundation
import HuggingFace
import MLXLMCommon
import Testing

@testable import MLXFMProbe

private let modelId = "maker/model"
private let commit = String(repeating: "a", count: 40)
private let weights = ["*.safetensors", "*.json", "*.jinja"]
private let words = ["*.json", "*.jinja"]
private let whole = [
    "config.json": "{}", "tokenizer.json": "{}", "tokenizer_config.json": "{}",
    "chat_template.jinja": "{{ messages }}", "model.safetensors": "weights",
]

private final class SilentHost {
    let url: URL
    private let listener: Int32

    init() throws {
        let opened = socket(AF_INET, SOCK_STREAM, 0)
        listener = opened
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        var size = socklen_t(MemoryLayout<sockaddr_in>.size)
        let bound = withUnsafeMutablePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(opened, $0, size) == 0 && listen(opened, 8) == 0
                    && getsockname(opened, $0, &size) == 0
            }
        }
        try #require(bound)
        url = try #require(URL(string: "http://127.0.0.1:\(UInt16(bigEndian: address.sin_port))"))
    }

    deinit { close(listener) }

    var wasAsked: Bool {
        var waiting = pollfd(fd: listener, events: Int16(POLLIN), revents: 0)
        return poll(&waiting, 1, 0) > 0
    }
}

@Suite("models on this Mac")
struct ModelsOnThisMacPins {
    private let cache = HubCache(
        cacheDirectory: FileManager.default.temporaryDirectory
            .appending(path: "models-on-this-mac-\(UUID().uuidString)"))

    private var folder: URL {
        cache.cacheDirectory.appending(path: "models--maker--model/snapshots/\(commit)")
    }

    private func hold(_ files: [String: String]) throws {
        let refs = cache.cacheDirectory.appending(path: "models--maker--model/refs")
        try? FileManager.default.removeItem(at: folder)
        for made in [folder, refs] {
            try FileManager.default.createDirectory(at: made, withIntermediateDirectories: true)
        }
        try commit.write(to: refs.appending(path: "main"), atomically: true, encoding: .utf8)
        for (name, text) in files {
            try text.write(to: folder.appending(path: name), atomically: true, encoding: .utf8)
        }
    }

    private func look(_ host: SilentHost, for patterns: [String], latest: Bool = false) async throws -> URL {
        let models = ModelsOnThisMac(cache: cache, host: host.url, wait: 0.5)
        return try await models.download(
            id: modelId, revision: nil, matching: patterns, useLatest: latest, progressHandler: { _ in })
    }

    private func forget() { try? FileManager.default.removeItem(at: cache.cacheDirectory) }

    @Test func a_model_on_disk_is_taken_and_nobody_is_asked() async throws {
        defer { forget() }
        let shards = #"{"weight_map":{"a":"model-1-of-2.safetensors","b":"model-2-of-2.safetensors"}}"#
        var sharded = whole
        sharded["model.safetensors"] = nil
        sharded["model.safetensors.index.json"] = shards
        let tokenizerOnly = sharded
        sharded["model-1-of-2.safetensors"] = "weights"
        sharded["model-2-of-2.safetensors"] = "weights"
        var staleIndex = whole
        staleIndex["model.safetensors.index.json"] = shards
        var templateInConfig = whole
        templateInConfig["chat_template.jinja"] = nil
        templateInConfig["tokenizer_config.json"] = #"{"chat_template":"{{ messages }}"}"#
        for (files, patterns) in [
            (whole, weights), (sharded, weights), (staleIndex, weights), (templateInConfig, weights),
            (tokenizerOnly, words),
        ] {
            try hold(files)
            let host = try SilentHost()
            let found = try await look(host, for: patterns)
            #expect(found.standardizedFileURL == folder.standardizedFileURL)
            #expect(!host.wasAsked, "\(files.keys.sorted())")
        }
    }

    @Test func a_half_downloaded_model_does_not_count() async throws {
        defer { forget() }
        var halves = whole.keys.map { name in whole.filter { $0.key != name } }
        var oneShard = whole
        oneShard["model.safetensors"] = nil
        oneShard["model-1-of-2.safetensors"] = "weights"
        halves.append(oneShard)
        oneShard["model.safetensors.index.json"] =
            #"{"weight_map":{"a":"model-1-of-2.safetensors","b":"model-2-of-2.safetensors"}}"#
        halves.append(oneShard)
        for name in ["model.safetensors", "tokenizer.json"] {
            var unfinished = whole
            unfinished[name] = nil
            try hold(unfinished)
            try FileManager.default.createSymbolicLink(
                atPath: folder.appending(path: name).path, withDestinationPath: "../../blobs/not-there")
            let host = try SilentHost()
            await #expect(throws: ModelsOnThisMac.NotHere.self) { try await look(host, for: weights) }
            #expect(host.wasAsked, "\(name) is a link to nothing")
        }
        for files in halves {
            try hold(files)
            let taken = try await HubClient(host: URL(string: "http://127.0.0.1:9")!, cache: cache)
                .downloadSnapshot(of: "maker/model", matching: weights, localFilesOnly: true)
            #expect(taken.lastPathComponent == commit, "the library itself takes a half")
            let host = try SilentHost()
            await #expect(throws: ModelsOnThisMac.NotHere.self) { try await look(host, for: weights) }
            #expect(host.wasAsked, "\(files.keys.sorted())")
        }
    }

    @Test func an_absent_model_is_refused_by_name_and_in_time() async throws {
        defer { forget() }
        let host = try SilentHost()
        let started = ContinuousClock.now
        let refused = await #expect(throws: ModelsOnThisMac.NotHere.self) {
            try await look(host, for: weights)
        }
        #expect(ContinuousClock.now - started < .seconds(5))
        #expect(refused?.id == modelId)
        #expect(refused?.localizedDescription.contains(modelId) == true)
        #expect(ModelsOnThisMac.wait <= 20)
    }

    @Test func the_newest_model_is_asked_for_when_it_is_wanted() async throws {
        defer { forget() }
        try hold(whole)
        let host = try SilentHost()
        let found = try await look(host, for: weights, latest: true)
        #expect(host.wasAsked)
        #expect(found.lastPathComponent == commit)
    }

    @Test func every_model_the_bridge_loads_is_looked_for_here_first() throws {
        let bridge = URL(filePath: #filePath).deletingLastPathComponent()
            .appending(path: "../../Sources/MLXFMProbe/MLXBridge.swift")
        let source = try String(contentsOf: bridge, encoding: .utf8)
        #expect(!source.contains("#hubDownloader"))
        #expect(source.components(separatedBy: ".loadContainer(\n").count == 3)
        #expect(source.components(separatedBy: "from: ModelsOnThisMac()").count == 3)
    }
}
