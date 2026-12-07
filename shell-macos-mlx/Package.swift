// swift-tools-version: 6.2
//
// A SEPARATE package from `shell-macos`, on purpose.
//
// `shell-macos` is Apple's framework surface and builds in ~0.3 s. Its lane
// asserts the toolchain, so a slow build there would cost every run and teach
// nothing. MLX compiles its C++ backend (`Cmlx`) from vendored source INSIDE
// the SwiftPM graph — that is a many-minutes build, once. Keeping it in its own
// package means the cheap lane stays cheap and the expensive one is explicit.
//
// WHAT THIS PROVES. `MLXFoundationModels` is an MLX adapter conforming to
// Apple's `FoundationModels.LanguageModel`, so an MLX model is usable directly
// with `LanguageModelSession` — same `Tool`s, same `@Generable` guided output,
// same streaming as `SystemLanguageModel`. That makes the two model tiers one
// line apart, in one language, with no sidecar, no HTTP listener, and no second
// implementation of the tool schema.
//
// WHAT THIS DOES NOT PROVE — and the sentence this file used to get wrong.
// An earlier version of this comment claimed the adapter gave "the same
// transcript" as `SystemLanguageModel`. For MULTI-TURN that is FALSE, and it is
// false for a reason that is now measured rather than suspected: with
// Qwen3.5-9B-4bit, turn 2 throws `runtime("No user query found in messages.")`
// on BOTH `LanguageModelSession` AND the mlx-native `ChatSession`. The
// adapter's one-tool-call session works; multi-turn memory does not.
//
// The single-tool-call path is therefore the whole of what has been shown to
// work. Anything that carries history across turns is a DIFFERENT claim and
// currently a negative one. Qwen3-0.6B-4bit does pass multi-turn, with a cold
// control; Qwen3.5-9B does not, on either surface.
//
// The weights are not implicated. The cause is NOT ESTABLISHED — an earlier
// version of this comment asserted it was the MLX executor's prefix matching,
// which the same-symmetry evidence does not license, since mlx-native
// `ChatSession` never goes through a `LanguageModelExecutor` at all. The single
// diagnosis, its evidence and its two hypotheses live in ONE place:
// `shell-macos/Sources/AppleFMProbe/ChatModelLayer.swift`, on `ChatModelId`.
// This file does not restate it, because it was restated four times and the
// copies drifted apart from the evidence.
//
// Until the cause is settled, Qwen3.5 is excluded from any chat path by a pin,
// not by convention.
//
// RESOLVED (CG-10, 2026-11-05 — this header's history is kept, its conclusion
// is not): the cause was the ENGINE, not the family — swift-jinja 1.3.0's
// slice evaluation returned EMPTY for implicit-range slices with a step, and
// Qwen3.5's template reverse-scans through exactly that construct (Qwen3
// carried the same scan without the raise). The dependency bump below
// (swift-jinja 3.0.0) is the fix, the multi-turn probe is green on the Qwen3.5
// tiers, and MLXChatTier is the measured-green roster. The negative claim
// above is retired everywhere; `ChatModelLayer` carries the pointer.
//
// UPSTREAM, recorded rather than patched here: `ChatSession.swift:129` in
// mlx-swift-lm documents a `loadModelContainer(id:)` overload that does not
// exist. That is upstream's file to fix, so it is a note and not a local edit.
//
// The architectures that were ruled out on memory grounds do not come back here:
// Bonsai and the LFM2.5 DWQ quant need a FORK of MLX for their Hadamard-rotated
// weights, and this is stock MLX. The point of the probe is the Qwen path, which
// is standard weights.
import PackageDescription

let package = Package(
    name: "MLXFMProbe",
    platforms: [
        // Matches `shell-macos`. The FM adapter itself needs the 27.0 SDK and is
        // guarded at the USE SITE — a package cannot raise its floor to 27
        // without making the package unusable everywhere below it.
        .macOS(.v15),
    ],
    products: [
        .library(name: "MLXFMProbe", targets: ["MLXFMProbe"]),
        .executable(name: "banner-experiment", targets: ["banner-experiment"]),
        .executable(name: "multi-turn-probe", targets: ["multi-turn-probe"]),
    ],
    dependencies: [
        // Default-on trait `FoundationModelsIntegration` gates MLXFoundationModels.
        // 18-KV MAIN ADOPTION (2026-11-14, the operator's named act): revision-pinned
        // to upstream main (ahead_by 95, head #790) — the return-to-tags law: when
        // 3.33.0 tags, this line re-points to the TAG and B0 re-verifies.
        // plans/improvements/18_KV_MAIN_ADOPTION_2026-11-14.md is the act's record.
        // RETURNED TO TAGS (2026-12-07 dep-refresh round): 3.33.0 tagged
        // upstream, so the revision pin re-points to the tag per the law
        // above. B0 re-verification rides the shell-macos CI lane (the MLX
        // C++ build is not run on the dev machine).
        .package(url: "https://github.com/ml-explore/mlx-swift-lm", from: "3.33.0"),
        // Not optional conveniences. `#huggingFaceLanguageModel` expands to code
        // that names `HubClient`/`HubCache` (module `HuggingFace`) and
        // `AutoTokenizer` (module `Tokenizers`). Without these two the macro
        // fails with `cannot find 'HuggingFace' in scope` — a diagnostic that
        // reads like a missing package rather than a missing import, which is
        // why it is recorded here rather than rediscovered.
        // swift-transformers 1.4.0 requires swift-huggingface >= 0.8.1.
        // 2026-12-07: resolves 0.13.0 (newest 0.x). swift-huggingface 1.0.1
        // exists, but the mlx 3.33 macro expansion synthesizes HubCache
        // weightsLocation against the 0.x surface — the 1.0 bump waits for
        // an MLX-build-verified named act on the xcode-27 lane.
    .package(url: "https://github.com/huggingface/swift-huggingface", from: "0.8.1"),
        // CG-10 fix (2026-11-05): 0.1.x resolved swift-jinja 1.3.0, whose slice
    // evaluation returns EMPTY for implicit-range slices with a step
    // (`messages[::-1]` on any 2+ element list) — measured by the template-debug
    // bisect. Qwen3.5's chat template reverse-scans the conversation through
    // exactly that construct, so EVERY turn after the first raised
    // "No user query found in messages." Upstream fixed it: swift-jinja #99
    // ("Distribute and fill slices as Jinja2 does", in 3.0.0) + the Jinja2
    // conformance suite #95. swift-transformers 1.4.0's range
    // (swift-jinja 2.4.2..<4.0.0) reaches the fixed engine.
    .package(url: "https://github.com/huggingface/swift-transformers", from: "1.4.0"),
        // CG-10 diagnostic import: the chat-template engine itself, declared so
        // template-debug can import it. This repo is the RENAMED upstream of the
        // old johnmai-dev/Jinja pin — declaring both collides on module "Jinja".
        .package(url: "https://github.com/huggingface/swift-jinja.git", from: "3.0.0"),
    ],
    targets: [
        .target(
            name: "MLXFMProbe",
            // Swift 5 language mode, and NOT a style preference.
            //
            // `#huggingFaceLanguageModel` expands to
            // `struct TokenizerBridge: Sendable { let upstream: any Tokenizer }`
            // (upstream `#adaptHuggingFaceTokenizer`). `any Tokenizer` is not
            // Sendable, so under Swift 6 language mode the macro's own output
            // fails to compile:
            //
            //   stored property 'upstream' of 'Sendable'-conforming struct
            //   'TokenizerBridge' has non-Sendable type 'any Tokenizer'
            //
            // That is a defect in mlx-swift-lm 3.32.3, reachable from a correct
            // consumer, and this is the consumer-side workaround pending an
            // upstream fix. Recorded here so the next reader does not remove it
            // as dead strictness and rediscover the wall.
            dependencies: [
                .product(name: "MLXFoundationModels", package: "mlx-swift-lm"),
                .product(name: "MLXLLM", package: "mlx-swift-lm"),
                .product(name: "MLXLMCommon", package: "mlx-swift-lm"),
                .product(name: "MLXHuggingFace", package: "mlx-swift-lm"),
                // Arm D (round 14): the grammar-constrained decoding engine
                // — the pinned 3.32.3 target that introduced it. Standalone
                // (CXGrammar + MLXLMCommon + MLX, macOS 14 floor); the
                // FoundationModelsIntegration trait gates only
                // MLXFoundationModels' dependency on it, not ours.
                .product(name: "MLXGuidedGeneration", package: "mlx-swift-lm"),
                .product(name: "HuggingFace", package: "swift-huggingface"),
                // `Tokenizers` is not a standalone product at the resolved 0.1.24 —
                // `Transformers` vends the same target, and SwiftPM makes every
                // target in a product importable. Upstream main does expose it
                // separately; this pins to what resolves today.
                .product(name: "Transformers", package: "swift-transformers"),
            ],
            swiftSettings: [.swiftLanguageMode(.v5)],
        ),
        // The banner experiment is an EXECUTABLE, not a test: it loads a 6 GB
        // model, so putting it behind `swift test` would make the package's test
        // lane download 6 GB and run for minutes on every invocation. It is a
        // measurement instrument, invoked deliberately.
        .executableTarget(
            name: "banner-experiment",
            dependencies: ["MLXFMProbe"],
            swiftSettings: [.swiftLanguageMode(.v5)],
        ),
        // Multi-turn memory probe. An executable like the banner experiment: it
        // loads a 6 GB model, so `swift test` is the wrong home. It asks the CHAT
        // product's question -- can the model carry context across turns -- which
        // the banner experiment did NOT (that used a fresh session per turn,
        // correct for a paired A/B and the wrong shape for chat).
        .executableTarget(
            name: "multi-turn-probe",
            dependencies: [
                "MLXFMProbe",
                // E1b: the direct text-tower load names LLMModelFactory.
                .product(name: "MLXLLM", package: "mlx-swift-lm"),
                // E1a (CG-10): the Qwen3.5-4B tier model is a VLM architecture
                // (`Qwen3_5ForConditionalGeneration`), so its container must come
                // from the VLM factory. The ModelFactoryRegistry discovers
                // `MLXVLM.TrampolineModelFactory` by RUNTIME class lookup
                // (MLXLMCommon/ModelFactory.swift:492) — the class exists in the
                // binary only when this target LINKS the product, so the
                // dependency is declared without importing its symbols.
                .product(name: "MLXVLM", package: "mlx-swift-lm"),
                // The load itself goes through `#huggingFaceLoadModelContainer` —
                // the macro expands to the FREE registry-routed
                // `loadModelContainer(from:using:configuration:)`, so one call
                // serves both the LLM and the VLM path, whichever factory can
                // construct the config.
                .product(name: "MLXHuggingFace", package: "mlx-swift-lm"),
                // The tokenizer-loader macro expansion references the `Tokenizers`
                // module directly; the consumer target must import it (same
                // reason as MLXFMProbe's own dependency above).
                .product(name: "Transformers", package: "swift-transformers"),
                // The downloader macro expansion names `HubClient`/`HubCache`
                // (module `HuggingFace`) — MLXFMProbe carries the identical
                // dependency for the identical reason.
                .product(name: "HuggingFace", package: "swift-huggingface"),
            ],
            swiftSettings: [.swiftLanguageMode(.v5)],
            // IMPROVE10 S1: the matrix rows carry a per-run content hash —
            // CryptoKit is a system framework (zero new dependencies), the
            // target just needs the link.
            linkerSettings: [.linkedFramework("CryptoKit")],
        ),
        // CG-10 diagnostic: bisects the Qwen3.5 turn-2 raise through the real
        // Jinja engine (swift-transformers -> johnmai-dev/Jinja). A measurement
        // instrument like the probes — invoked deliberately, never in CI.
        .executableTarget(
            name: "template-debug",
            dependencies: [
                .product(name: "Transformers", package: "swift-transformers"),
                .product(name: "Jinja", package: "swift-jinja"),
            ],
            swiftSettings: [.swiftLanguageMode(.v5)],
        ),
        .testTarget(name: "MLXFMProbeTests", dependencies: [
            "MLXFMProbe",
            // CG-11 (E1/E4): the env-gated live pins load the CI model
            // (Qwen3-0.6B-4bit) through the SAME macro path the probe uses —
            // `#hubDownloader()`/`#huggingFaceTokenizerLoader()` expand to code
            // naming `MLXLMCommon.Downloader`, `AutoTokenizer` (Tokenizers) and
            // `HubClient`/`HubCache` (HuggingFace), and the P-1/P-5 pins read
            // them through `MLXLLM`'s `LLMModelFactory` text-tower path. Same
            // dependencies, same reasons, as the multi-turn-probe target above.
            .product(name: "MLXLLM", package: "mlx-swift-lm"),
            .product(name: "MLXHuggingFace", package: "mlx-swift-lm"),
            .product(name: "Transformers", package: "swift-transformers"),
            .product(name: "HuggingFace", package: "swift-huggingface"),
        ]),
    ]
)
