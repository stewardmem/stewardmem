import Foundation
import Synchronization

private let maxPathBytes = 4_096
private let maxIdBytes = 64
private let maxBookmarkBytes = 16 * 1024
private let maxEncodedBytes = (maxBookmarkBytes + 2) / 3 * 4
private let maxHeld = 256
private let held = Mutex<[String: URL]>([:])

let bookmarkOperations = ["bookmark.store", "bookmark.resolve", "access.start", "access.stop"]

private func text(_ args: [String: Any], _ key: String, _ cap: Int) throws -> String {
    guard let value = args[key] as? String, !value.isEmpty, value.utf8.count <= cap else {
        throw refusal("native_args_invalid", "\(key) is missing, empty or longer than \(cap) bytes")
    }
    return value
}

private func resolved(_ args: [String: Any]) throws -> (url: URL, stale: Bool) {
    guard let data = Data(base64Encoded: try text(args, "bookmark", maxEncodedBytes)) else {
        throw refusal("native_args_invalid", "bookmark is not base64")
    }
    var stale = false
    let url = try URL(
        resolvingBookmarkData: data, options: .withSecurityScope, relativeTo: nil, bookmarkDataIsStale: &stale)
    return (url, stale)
}

func performBookmark(_ op: String, _ args: [String: Any]) throws -> [String: Any] {
    switch op {
    case "bookmark.store":
        let path = try text(args, "path", maxPathBytes)
        guard path.hasPrefix("/") else { throw refusal("native_args_invalid", "path is not absolute") }
        let data = try URL(fileURLWithPath: path, isDirectory: true)
            .bookmarkData(options: .withSecurityScope, includingResourceValuesForKeys: nil, relativeTo: nil)
        guard data.count <= maxBookmarkBytes else {
            throw refusal("grant_bookmark_stale", "the bookmark is larger than \(maxBookmarkBytes) bytes")
        }
        return ["bookmark": data.base64EncodedString()]
    case "bookmark.resolve":
        let (url, stale) = try resolved(args)
        return ["path": url.path, "stale": stale]
    case "access.start":
        let id = try text(args, "id", maxIdBytes)
        let (url, stale) = try resolved(args)
        let started = try held.withLock { held -> Bool in
            held.removeValue(forKey: id)?.stopAccessingSecurityScopedResource()
            guard held.count < maxHeld else {
                throw refusal("grant_bookmark_stale", "access is already held for \(maxHeld) folders")
            }
            let started = url.startAccessingSecurityScopedResource()
            if started { held[id] = url }
            return started
        }
        return ["path": url.path, "stale": stale, "started": started]
    case "access.stop":
        let id = try text(args, "id", maxIdBytes)
        let url = held.withLock { $0.removeValue(forKey: id) }
        url?.stopAccessingSecurityScopedResource()
        return ["stopped": url != nil]
    default:
        throw refusal("native_operation_unknown", "the kit has no such operation")
    }
}
