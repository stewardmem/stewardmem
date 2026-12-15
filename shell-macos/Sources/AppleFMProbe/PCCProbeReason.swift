import Foundation

#if canImport(FoundationModels)
import FoundationModels

/// Why the Private Cloud Compute probe did not answer, as one short string.
///
/// `pccGeneration: "refused"` alone cannot tell a signing fault from a used-up
/// quota or a missing network, and the first entitled run happens on TestFlight
/// where nobody can attach a debugger. The class comes first and any evidence
/// follows in parentheses, so a log line stays readable when the class is wrong.
///
/// Built from error TYPES, DOMAINS and CODES only. Descriptions are never read:
/// the framework's own text can quote the prompt.
@available(macOS 27.0, *)
public enum PCCProbeReason {

    public static let timedOut = "timeout"
    public static let quota = "quota"
    public static let emptyAnswer = "other:empty_answer"

    /// The model reports itself unavailable, so nothing was asked of it.
    public static func unavailable(
        _ reason: PrivateCloudComputeLanguageModel.Availability.UnavailableReason
    ) -> String {
        switch reason {
        case .deviceNotEligible: "device_not_eligible"
        case .systemNotReady: "system_not_ready"
        @unknown default: "other:unavailable"
        }
    }

    public static func classify(_ error: any Error) -> String {
        if let cloud = error as? PrivateCloudComputeLanguageModel.Error {
            switch cloud {
            case .networkFailure: return "network"
            case .quotaLimitReached: return quota
            case .serviceUnavailable: return "service_unavailable"
            @unknown default: return "other:PrivateCloudCompute.unlisted"
            }
        }
        // `LanguageModelSession.GenerationError` is not checked: it is
        // deprecated in macOS 27, and a too-long prompt arrives as
        // `LanguageModelError` whether the caller is built for macOS 15, 26
        // or 27 (measured 2026-12-15, macOS 27.2.1).
        if let model = error as? LanguageModelError {
            switch model {
            case .timeout: return timedOut
            // Too many requests in a short time, not the daily quota.
            case .rateLimited: return "rate_limited"
            case .contextSizeExceeded: return "other:contextSizeExceeded"
            case .guardrailViolation: return "other:guardrailViolation"
            case .refusal: return "other:refusal"
            case .unsupportedCapability: return "other:unsupportedCapability"
            case .unsupportedTranscriptContent: return "other:unsupportedTranscriptContent"
            case .unsupportedGenerationGuide: return "other:unsupportedGenerationGuide"
            case .unsupportedLanguageOrLocale: return "other:unsupportedLanguageOrLocale"
            @unknown default: return "other:LanguageModelError.unlisted"
            }
        }
        let chain = causes(of: error as NSError)
        // What a caller WITHOUT the private-cloud-compute key gets: two
        // `FoundationModels` wrappers around this code (measured 2026-12-15).
        // Strong evidence of a signing fault, not proof: no entitled run has
        // shown yet that the code never appears for another cause.
        if let cause = chain.first(where: {
            $0.domain == "ModelManagerServices.ModelManagerError" && $0.code == 1046
        }) {
            return "missing_entitlement (\(evidence(cause)))"
        }
        if let cause = chain.first(where: { networkDomains.contains($0.domain) }) {
            return "network (\(evidence(cause)))"
        }
        return "other (\(chain.map(evidence).joined(separator: " > ")))"
    }

    private static let networkDomains: Set<String> = [
        NSURLErrorDomain, "kCFErrorDomainCFNetwork", "NWPOSIXErrorDomain",
        "Network.NWError",
    ]

    private static func evidence(_ error: NSError) -> String {
        "\(error.domain) \(error.code)"
    }

    /// The error and everything nested under it, outermost first. Bounded,
    /// because the chain is the framework's and a cycle must not spin.
    private static func causes(of error: NSError) -> [NSError] {
        var found: [NSError] = []
        var queue = [error]
        while !queue.isEmpty, found.count < 8 {
            let next = queue.removeFirst()
            found.append(next)
            if let many = next.userInfo[NSMultipleUnderlyingErrorsKey] as? [NSError] {
                queue.append(contentsOf: many)
            }
            if let one = next.userInfo[NSUnderlyingErrorKey] as? NSError {
                queue.append(one)
            }
        }
        return found
    }
}
#endif
