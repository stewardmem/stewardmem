import Foundation
import Testing

#if canImport(FoundationModels)
import FoundationModels

@testable import AppleFMProbe

/// The probe's reason is the only thing a TestFlight build can tell us about a
/// PCC refusal, so every class is pinned here from a constructed error.
@Suite("PCC probe reason")
struct PCCProbeReasonTests {

    private static func wrapped(_ inner: NSError, key: String) -> NSError {
        let value: Any = key == NSMultipleUnderlyingErrorsKey ? [inner] : inner
        return NSError(
            domain: "FoundationModels.LanguageModelError", code: -1,
            userInfo: [key: value]
        )
    }

    @Test("the missing key is found at the depth the framework buries it")
    func missingEntitlement() {
        guard #available(macOS 27.0, *) else { return }
        // The measured shape, 2026-12-15: two wrappers, then the cause.
        let cause = NSError(domain: "ModelManagerServices.ModelManagerError", code: 1046)
        let key = NSMultipleUnderlyingErrorsKey
        let measured = Self.wrapped(Self.wrapped(cause, key: key), key: key)
        let expected = "missing_entitlement (ModelManagerServices.ModelManagerError 1046)"
        #expect(PCCProbeReason.classify(measured) == expected)
        let single = Self.wrapped(cause, key: NSUnderlyingErrorKey)
        #expect(PCCProbeReason.classify(single) == expected)
        // Another code in the same domain is NOT a signing fault.
        let other = Self.wrapped(
            NSError(domain: "ModelManagerServices.ModelManagerError", code: 1000), key: key
        )
        #expect(PCCProbeReason.classify(other).hasPrefix("other ("))
        #expect(PCCProbeReason.classify(other).hasSuffix("ModelManagerError 1000)"))
    }

    @Test("PCC's own errors keep their names")
    func cloudErrors() {
        guard #available(macOS 27.0, *) else { return }
        typealias Cloud = PrivateCloudComputeLanguageModel.Error
        #expect(
            PCCProbeReason.classify(Cloud.networkFailure(.init(debugDescription: "x")))
                == "network")
        #expect(
            PCCProbeReason.classify(Cloud.quotaLimitReached(.init(debugDescription: "x")))
                == "quota")
        #expect(
            PCCProbeReason.classify(Cloud.serviceUnavailable(.init(debugDescription: "x")))
                == "service_unavailable")
    }

    @Test("a rate limit is not the daily quota, and a timeout is a timeout")
    func modelErrors() {
        guard #available(macOS 27.0, *) else { return }
        #expect(
            PCCProbeReason.classify(
                LanguageModelError.rateLimited(.init(resetDate: nil, debugDescription: "x")))
                == "rate_limited")
        #expect(
            PCCProbeReason.classify(LanguageModelError.timeout(.init(debugDescription: "x")))
                == "timeout")
        #expect(
            PCCProbeReason.classify(
                LanguageModelError.guardrailViolation(.init(debugDescription: "x")))
                == "other:guardrailViolation")
    }

    @Test("a wrapped network error reads as network")
    func wrappedNetwork() {
        guard #available(macOS 27.0, *) else { return }
        let offline = NSError(domain: NSURLErrorDomain, code: NSURLErrorNotConnectedToInternet)
        #expect(
            PCCProbeReason.classify(Self.wrapped(offline, key: NSUnderlyingErrorKey))
                == "network (NSURLErrorDomain -1009)")
    }

    @Test("no error text reaches the reason")
    func noDescriptions() {
        guard #available(macOS 27.0, *) else { return }
        let secret = "the prompt said: my passphrase"
        let noisy = NSError(
            domain: "Some.Domain", code: 7,
            userInfo: [NSLocalizedDescriptionKey: secret, NSDebugDescriptionErrorKey: secret]
        )
        #expect(PCCProbeReason.classify(noisy) == "other (Some.Domain 7)")
        let refused = LanguageModelError.guardrailViolation(.init(debugDescription: secret))
        #expect(!PCCProbeReason.classify(refused).contains("passphrase"))
    }
}
#endif
