import AppIntents
import AppKit

public struct OpenAppIntent: AppIntent {
    public static let title: LocalizedStringResource = "Open StewardMem"
    public static let description = IntentDescription("Brings StewardMem to the front.")

    @available(macOS 26.0, *)
    public static var supportedModes: IntentModes { .background }

    public init() {}

    @MainActor
    public func perform() async throws -> some IntentResult {
        let settings = NSWorkspace.OpenConfiguration()
        _ = try await NSWorkspace.shared.openApplication(at: Bundle.main.bundleURL, configuration: settings)
        return .result()
    }
}

public struct StewardMemShortcuts: AppShortcutsProvider {
    public static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: FindNoteIntent(), phrases: ["Find my note in \(.applicationName)"],
            shortTitle: "Find Note", systemImageName: "magnifyingglass")
        AppShortcut(
            intent: SaveNoteIntent(), phrases: ["Save this to \(.applicationName)"],
            shortTitle: "Save Note", systemImageName: "square.and.arrow.down")
        AppShortcut(
            intent: OpenAppIntent(), phrases: ["Open \(.applicationName)"],
            shortTitle: "Open StewardMem", systemImageName: "macwindow")
    }
}
