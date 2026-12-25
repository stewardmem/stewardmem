import Foundation

public enum Kit27 {
    public typealias Wait = (@escaping @Sendable () async throws -> Void) throws -> Void

    public static let operations = [
        "activity.start", "activity.update", "activity.end", "activity.end_all", "activity.list",
    ]
    public static let needsMacOS273 = true
    public static let liveActivities = false

    public static func run(_ op: String, _ args: [String: Any], _ wait: Wait) throws -> [String: Any] {
        throw NSError(domain: "needs_macos_27_3", code: 0)
    }
}
