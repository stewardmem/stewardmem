#if canImport(FoundationModels)
import FoundationModels

public enum TagFailure: String, CaseIterable, Sendable {
    case assetsUnavailable = "assets_unavailable"
    case concurrentRequests = "concurrent_requests"
    case contextSizeExceeded = "context_size_exceeded"
    case decodingFailure = "decoding_failure"
    case guardrailViolation = "guardrail_violation"
    case rateLimited = "rate_limited"
    case refusal = "refusal"
    case timeout = "timeout"
    case unsupportedCapability = "unsupported_capability"
    case unsupportedGenerationGuide = "unsupported_generation_guide"
    case unsupportedLanguageOrLocale = "unsupported_language_or_locale"
    case unsupportedTranscriptContent = "unsupported_transcript_content"

    @available(macOS 26.0, *)
    public init?(_ error: any Error) {
        if #available(macOS 27.0, *), let named = Self.current(error) {
            self = named
            return
        }
        guard let model = error as? LanguageModelSession.GenerationError else { return nil }
        switch model {
        case .exceededContextWindowSize: self = .contextSizeExceeded
        case .assetsUnavailable: self = .assetsUnavailable
        case .guardrailViolation: self = .guardrailViolation
        case .unsupportedGuide: self = .unsupportedGenerationGuide
        case .unsupportedLanguageOrLocale: self = .unsupportedLanguageOrLocale
        case .decodingFailure: self = .decodingFailure
        case .rateLimited: self = .rateLimited
        case .concurrentRequests: self = .concurrentRequests
        case .refusal: self = .refusal
        @unknown default: return nil
        }
    }

    @available(macOS 27.0, *)
    private static func current(_ error: any Error) -> TagFailure? {
        if let model = error as? LanguageModelError {
            switch model {
            case .contextSizeExceeded: return .contextSizeExceeded
            case .rateLimited: return .rateLimited
            case .guardrailViolation: return .guardrailViolation
            case .refusal: return .refusal
            case .unsupportedCapability: return .unsupportedCapability
            case .unsupportedTranscriptContent: return .unsupportedTranscriptContent
            case .unsupportedGenerationGuide: return .unsupportedGenerationGuide
            case .unsupportedLanguageOrLocale: return .unsupportedLanguageOrLocale
            case .timeout: return .timeout
            @unknown default: return nil
            }
        }
        if let session = error as? LanguageModelSession.Error, case .concurrentRequests = session {
            return .concurrentRequests
        }
        if let system = error as? SystemLanguageModel.Error, case .assetsUnavailable = system {
            return .assetsUnavailable
        }
        return nil
    }
}
#endif
