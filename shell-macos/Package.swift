// swift-tools-version: 6.0
import PackageDescription

// The Swift half of the shell's Apple-Intelligence bridge.
//
// This package is a PROBE, not the product. It exists so CI can answer one
// question that no Linux lane can: does the FoundationModels surface we
// intend to build against still compile, and still bind, against the macOS
// 27 SDK? Its entire value is that it is small enough to review in one
// sitting and touches no product code.
//
// The bridge proper moves here when the shell ships on-device generation.
// Until then this is the whole Swift surface, deliberately.
//
// Nothing here is compiled by `shell.yml`, which stays on ubuntu-latest and
// is byte-identical to before this package existed. The macOS half is gated
// by `.github/workflows/shell-macos.yml` on the `xcode-27` runner.
let stubbed = Context.environment["SHELL_NATIVE_KIT"] == "stub"
let kitSettings: [SwiftSetting] =
    [.swiftLanguageMode(.v6)] + (stubbed ? [.define("SHELL_NATIVE_KIT_STUB")] : [])

let package = Package(
    name: "BrainShellAppleFM",
    platforms: [.macOS(.v15)],
    products: [
        .library(name: "AppleFMProbe", targets: ["AppleFMProbe"]),
        .executable(name: "brain-afm", targets: ["brain-afm"]),
        .executable(name: "shell-vision", targets: ["shell-vision"]),
        .executable(name: "shell-talk", targets: ["shell-talk"]),
        .library(name: "ShellNativeKit", type: .static, targets: ["ShellNativeKit"])
    ],
    dependencies: [
        // The MLX tier (CG-10): the bridge child's `.mlx` session kind
        // constructs `ChatSession`s through this package — whose own
        // `mlx-swift-lm` is revision-pinned to upstream main since the
        // 18-KV MAIN ADOPTION (2026-11-14; the return-to-tags law re-points
        // it when 3.33.0 tags). Local path, not a registry fetch.
        .package(path: "../shell-macos-mlx"),
    ],
    targets: [
        .target(
            name: "AppleFMProbe",
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        // The bridge executable (the chat spine, Round 1): JSONL over stdio,
        // one request per line in, one event per line out. It holds the
        // stateful `LanguageModelSession`s (the framework has no seed-history
        // API, so conversation continuity lives HERE, behind the kernel's
        // audit copy), reuses ChatModelLayer's router/trimmer/planner as-is,
        // and reaches no network except Apple's own framework (PCC).
        .executableTarget(
            name: "brain-afm",
            dependencies: [
                "AppleFMProbe",
                .product(name: "MLXFMProbe", package: "shell-macos-mlx"),
            ],
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        // The OCR sidecar (IMPROVE05): one-shot per document, the
        // extract-document lifecycle with brain-afm's JSONL framing. No
        // package dependencies — Vision and CoreGraphics are system
        // frameworks; nothing here touches the network or a model provider.
        // The framing tests spawn the built binary (the honest wire) rather
        // than importing it — a hyphenated executable name has no importable
        // module, and the wire is the contract under test.
        .executableTarget(
            name: "shell-vision",
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        // Talk's listener: on-device speech to text from the microphone,
        // one utterance per run, JSON lines out. TalkCore holds what needs
        // no microphone (when an utterance ends, its words, the event
        // lines) so it is tested without one. System frameworks only.
        .target(
            name: "TalkCore",
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        .executableTarget(
            name: "shell-talk",
            dependencies: ["TalkCore"],
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        .target(
            name: "ShellNativeKit",
            dependencies: [.target(name: stubbed ? "ShellNativeKit27Stub" : "ShellNativeKit27")],
            swiftSettings: kitSettings
        ),
        .target(
            name: "ShellNativeKit27Stub",
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        .testTarget(
            name: "ShellNativeKitTests",
            dependencies: ["ShellNativeKit", "ShellNativeKit27Stub"]
                + (stubbed ? [] : ["ShellNativeKit27"]),
            swiftSettings: kitSettings
        ),
        .testTarget(
            name: "TalkCoreTests",
            dependencies: ["TalkCore"],
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        .testTarget(
            name: "shell-visionTests",
            dependencies: ["shell-vision"],
            // The fixture corpus is read from the SOURCE tree at #filePath
            // (the apple-verified-quotes.txt precedent): corpus data the
            // tests compare against stays next to the reviewer.
            exclude: [],
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        .testTarget(
            name: "AppleFMProbeTests",
            dependencies: ["AppleFMProbe"],
            // `apple-verified-quotes.txt` is read from the SOURCE tree at
            // `#filePath` rather than bundled: it is corpus data the pin
            // compares against, and a reviewer reading the test needs to read
            // it next to the test. Declaring it a resource would copy it into
            // the bundle and make the reviewed copy and the compared copy
            // different artifacts.
            exclude: [
                "apple-verified-quotes.txt",
                "golden-vitamin-d.json",
                "golden-green-tea.json",
                "abstain-battery.json"
            ],
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
    ] + (stubbed ? [] : [
        .target(
            name: "ShellNativeKit27",
            swiftSettings: [.swiftLanguageMode(.v6)]
        ),
        .executableTarget(
            name: "JobsWidget",
            dependencies: ["ShellNativeKit27"],
            swiftSettings: [.swiftLanguageMode(.v6)],
            linkerSettings: [.unsafeFlags(["-Xlinker", "-e", "-Xlinker", "_NSExtensionMain"])]
        ),
    ])
)
