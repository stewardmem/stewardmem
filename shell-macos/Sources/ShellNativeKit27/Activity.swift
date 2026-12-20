import ActivityKit
import Foundation

public enum Kit27 {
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

    public static func run(_ op: String, _ args: [String: Any]) throws -> [String: Any] {
        throw NSError(domain: needsMacOS273 ? "needs_macos_27_3" : "native_unavailable", code: 0)
    }
}
