import AppKit
import ServiceManagement
import Synchronization

#if SHELL_NATIVE_KIT_STUB
import ShellNativeKit27Stub
#else
import ShellNativeKit27
#endif

private let maxArgumentBytes = 64 * 1024
private let maxAnswerBytes = 1024 * 1024
private let buffersAlive = Atomic<Int>(0)
private let activityWait = DispatchTimeInterval.seconds(5)

let ownOperations =
    ["anchor", "capabilities", "dock.badge", "settings.login_items"] + bookmarkOperations + surfaceOperations
    + indexOperations + signatureOperations

func perform(_ op: String, _ args: [String: Any]) throws -> [String: Any] {
    switch op {
    case "anchor":
        return ["alive": buffersAlive.load(ordering: .relaxed)]
    case "capabilities":
        return ["live_activities": Kit27.liveActivities, "needs_macos_27_3": Kit27.needsMacOS273]
    case "dock.badge":
        guard args.count == 1, let count = args["count"] as? Int, count >= 0 else {
            throw refusal("native_args_invalid", "a count is needed")
        }
        let label = count == 0 ? "" : String(count)
        Task { @MainActor in NSApp?.dockTile.badgeLabel = label }
        return ["label": label]
    case "settings.login_items":
        SMAppService.openSystemSettingsLoginItems()
        return [:]
    case _ where bookmarkOperations.contains(op):
        return try performBookmark(op, args)
    case _ where surfaceOperations.contains(op):
        return try performSurface(op, args)
    case _ where indexOperations.contains(op):
        return try performIndex(op, args)
    case _ where signatureOperations.contains(op):
        return try performSignature(args)
    default:
        return try Kit27.run(op, args) { work in
            try waited(activityWait, or: refusal("live_activities_unavailable", "macOS did not answer"), work)
        }
    }
}

func refusal(_ code: String, _ message: String) -> NSError {
    NSError(domain: code, code: 0, userInfo: [NSLocalizedDescriptionKey: message])
}

private final class Told: Sendable {
    let failure = Mutex<(any Error)?>(nil)
    let done = DispatchSemaphore(value: 0)
}

func waited(
    _ wait: DispatchTimeInterval, or late: NSError, _ work: @escaping @Sendable () async throws -> Void
) throws {
    let told = Told()
    let task = Task.detached {
        do { try await work() } catch { told.failure.withLock { $0 = error } }
        told.done.signal()
    }
    guard told.done.wait(timeout: .now() + wait) == .success else {
        task.cancel()
        throw late
    }
    if let error = told.failure.withLock({ $0 }) { throw error }
}

func answered(_ body: () throws -> [String: Any]) -> [String: Any] {
    do {
        return ["ok": true, "value": try body()]
    } catch {
        let error = error as NSError
        let code = error.code == 0 ? error.domain : "\(error.domain).\(error.code)"
        return ["ok": false, "code": code, "message": error.localizedDescription]
    }
}

private func arguments(_ text: UnsafePointer<CChar>?) throws -> [String: Any] {
    guard let text, strnlen(text, maxArgumentBytes + 1) <= maxArgumentBytes,
        let json = String(validatingCString: text),
        let object = try? JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any]
    else { throw refusal("native_args_invalid", "the arguments are not one JSON object of at most 64 KiB") }
    return object
}

private func encoded(_ answer: [String: Any]) -> Data? {
    guard JSONSerialization.isValidJSONObject(answer),
        let json = try? JSONSerialization.data(withJSONObject: answer, options: [.sortedKeys])
    else { return nil }
    return json.count <= maxAnswerBytes ? json : nil
}

@_cdecl("smn_call")
public func smnCall(
    _ op: UnsafePointer<CChar>?, _ args: UnsafePointer<CChar>?,
    _ out: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
) -> Int32 {
    guard let out else { return 1 }
    let answer = answered {
        guard let name = op.flatMap(String.init(validatingCString:)),
            ownOperations.contains(name) || Kit27.operations.contains(name)
        else { throw refusal("native_operation_unknown", "the kit has no such operation") }
        return try perform(name, arguments(args))
    }
    let unwritable = answered { throw refusal("native_unavailable", "the answer cannot be written") }
    let json = encoded(answer) ?? encoded(unwritable) ?? Data()
    out.pointee = strdup(String(decoding: json, as: UTF8.self))
    guard out.pointee != nil else { return 2 }
    buffersAlive.add(1, ordering: .relaxed)
    return 0
}

@_cdecl("smn_free")
public func smnFree(_ answer: UnsafeMutablePointer<CChar>?) {
    guard let answer else { return }
    free(answer)
    buffersAlive.subtract(1, ordering: .relaxed)
}

@_cdecl("smn_anchor")
public func smnAnchor() {}
