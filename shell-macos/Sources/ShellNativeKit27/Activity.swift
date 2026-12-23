import ActivityKit
import Foundation

private let maxPhaseBytes = 64
private let maxSeconds = 4 * 3_600
private let extensionBundle = "StewardMemJobs.appex"
private let contentFields: Set<String> = ["id", "phase", "done", "total", "waiting"]

public enum JobKind: String, Codable, Sendable {
    case coding, `import`, reindex
}

public struct JobAttributes: Codable, Sendable {
    public let id: String
    public let kind: JobKind

    public var link: URL? { URL(string: "stewardmem://job/\(id)") }
}

public struct JobContent: Codable, Hashable, Sendable {
    public let phase: String
    public let done: Int
    public let total: Int
    public let waiting: Bool
}

@available(macOS 27.3, *)
extension JobAttributes: ActivityAttributes {
    public typealias ContentState = JobContent
}

protocol LiveSurface: Sendable {
    var live: [String] { get }
    var held: [String] { get }
    func start(_ job: JobAttributes, _ content: JobContent, staleAfter: TimeInterval) throws
    func update(_ id: String, _ content: JobContent, staleAfter: TimeInterval, alert: Bool) async
    func end(_ id: String, _ last: JobContent, linger: TimeInterval) async
    func endAll() async
}

func waitingWords(
    _ kind: JobKind, in bundle: Bundle
) -> (title: LocalizedStringResource, body: LocalizedStringResource) {
    func word(_ key: String) -> LocalizedStringResource {
        "\(bundle.localizedString(forKey: key, value: nil, table: nil))"
    }
    return (word("jobs.kind.\(kind.rawValue)"), word("jobs.state.waiting_approval"))
}

@available(macOS 27.3, *)
struct MenuBar: LiveSurface {
    private var all: [Activity<JobAttributes>] { Activity<JobAttributes>.activities }
    private var running: [Activity<JobAttributes>] {
        all.filter { ![.ended, .dismissed].contains($0.activityState) }
    }

    var live: [String] { running.map(\.attributes.id) }
    var held: [String] { all.map(\.attributes.id) }

    func start(_ job: JobAttributes, _ content: JobContent, staleAfter: TimeInterval) throws {
        do {
            _ = try Activity.request(
                attributes: job, content: ActivityContent(state: content, staleDate: .now + staleAfter), pushType: nil,
                style: .standard)
        } catch {
            throw named(error)
        }
    }

    func update(_ id: String, _ content: JobContent, staleAfter: TimeInterval, alert: Bool) async {
        for activity in running where activity.attributes.id == id {
            await activity.update(
                ActivityContent(state: content, staleDate: .now + staleAfter),
                alertConfiguration: alert ? waiting(activity.attributes.kind) : nil)
        }
    }

    private func waiting(_ kind: JobKind) -> AlertConfiguration? {
        let home = Bundle.main.builtInPlugInsURL?.appendingPathComponent(extensionBundle)
        guard let bundle = home.flatMap(Bundle.init(url:)) else { return nil }
        let words = waitingWords(kind, in: bundle)
        return AlertConfiguration(title: words.title, body: words.body, sound: .default)
    }

    func end(_ id: String, _ last: JobContent, linger: TimeInterval) async {
        for activity in running where activity.attributes.id == id {
            await activity.end(
                ActivityContent(state: last, staleDate: nil),
                dismissalPolicy: linger > 0 ? .after(.now + linger) : .immediate)
        }
    }

    func endAll() async {
        for activity in all { await activity.end(nil, dismissalPolicy: .immediate) }
    }
}

private func refused(_ code: String, _ message: String) -> NSError {
    NSError(domain: code, code: 0, userInfo: [NSLocalizedDescriptionKey: message])
}

@available(macOS 27.3, *)
func named(_ error: any Error) -> NSError {
    let off = error as? ActivityAuthorizationError == .denied
    return refused(off ? "live_activities_off" : "live_activities_unavailable", String(describing: error))
}

private func admitted(_ args: [String: Any], _ fields: Set<String>) throws -> String? {
    let id = args["id"] as? String
    let named = id.map { UUID(uuidString: $0)?.uuidString.lowercased() == $0 } ?? !fields.contains("id")
    guard named, Set(args.keys) == fields else {
        throw refused("native_args_invalid", "the fields are \(fields.sorted()) and id is a job's")
    }
    return id
}

private func content(_ args: [String: Any]) throws -> JobContent {
    guard let phase = args["phase"] as? String, phase.utf8.count <= maxPhaseBytes,
        phase.utf8.allSatisfy({ (0x61...0x7A).contains($0) || $0 == 0x5F }),
        let done = args["done"] as? Int, let total = args["total"] as? Int, min(done, total) >= 0,
        let waiting = args["waiting"] as? Bool
    else { throw refused("native_args_invalid", "the content is one phase word, two counts and a flag") }
    return JobContent(phase: phase, done: done, total: total, waiting: waiting)
}

private func seconds(_ args: [String: Any], _ name: String) throws -> TimeInterval {
    guard let count = args[name] as? Int, (0...maxSeconds).contains(count) else {
        throw refused("native_args_invalid", "\(name) is a count of seconds, at most \(maxSeconds)")
    }
    return TimeInterval(count)
}

func performActivity(
    _ op: String, _ args: [String: Any], _ surface: some LiveSurface, _ wait: Kit27.Wait
) throws -> [String: Any] {
    switch op {
    case "activity.start":
        guard let id = try admitted(args, contentFields.union(["kind", "stale_after"])),
            let kind = (args["kind"] as? String).flatMap(JobKind.init)
        else { throw refused("native_args_invalid", "the kind is not one that is shown") }
        try surface.start(
            JobAttributes(id: id, kind: kind), content(args), staleAfter: seconds(args, "stale_after"))
        return [:]
    case "activity.update":
        let id = try admitted(args, contentFields.union(["stale_after", "alert"]))
        let (content, staleAfter) = (try content(args), try seconds(args, "stale_after"))
        guard let alert = args["alert"] as? Bool else { throw refused("native_args_invalid", "alert is a flag") }
        guard let id, surface.live.contains(id) else { return ["updated": false] }
        try wait { await surface.update(id, content, staleAfter: staleAfter, alert: alert) }
        return ["updated": true]
    case "activity.end":
        let id = try admitted(args, contentFields.union(["linger"]))
        let (last, linger) = (try content(args), try seconds(args, "linger"))
        guard let id, surface.live.contains(id) else { return ["ended": 0] }
        try wait { await surface.end(id, last, linger: linger) }
        return ["ended": 1]
    case "activity.end_all":
        _ = try admitted(args, [])
        let count = surface.held.count
        if count > 0 { try wait { await surface.endAll() } }
        return ["ended": count]
    default:
        _ = try admitted(args, [])
        return ["ids": surface.live]
    }
}

public enum Kit27 {
    public typealias Wait = (@escaping @Sendable () async throws -> Void) throws -> Void

    public static let operations = [
        "activity.start", "activity.update", "activity.end", "activity.end_all", "activity.list",
    ]

    public static var needsMacOS273: Bool {
        if #available(macOS 27.3, *) { false } else { true }
    }

    public static var liveActivities: Bool {
        guard #available(macOS 27.3, *) else { return false }
        return ActivityAuthorizationInfo().areActivitiesEnabled
    }

    public static func run(_ op: String, _ args: [String: Any], _ wait: Wait) throws -> [String: Any] {
        guard #available(macOS 27.3, *) else { throw NSError(domain: "needs_macos_27_3", code: 0) }
        return try performActivity(op, args, MenuBar(), wait)
    }
}
