#if canImport(FoundationModels)
import FoundationModels

@available(macOS 26.0, *)
extension LanguageModelSession {
    public func settle(within limit: Duration = .seconds(5)) async {
        await Task {
            let end = ContinuousClock.now + limit
            while isResponding, ContinuousClock.now < end {
                try? await Task.sleep(for: .milliseconds(5))
            }
        }.value
    }
}
#endif
