//! Link clang's runtime library on macOS when an ONNX Runtime feature is on.
//!
//! `ort-sys` 2.0.0-rc.15 downloads a prebuilt ONNX Runtime for macOS that was
//! compiled with `@available` checks (its CoreML code). Those compile to calls
//! to `___isPlatformVersionAtLeast`, which lives in clang's runtime library
//! (`libclang_rt.osx.a`), not in Rust's `compiler_builtins`. rustc does not
//! link clang's runtime, so every macOS build with `rerank-tier`,
//! `neural-embed` or `injection-classifier` failed at the link step with
//! "Undefined symbols: ___isPlatformVersionAtLeast" (measured 2026-12-08 on
//! the v1.29.52 dependency refresh; `ort-sys` rc.13 did not need it).
//!
//! This asks the C compiler where its runtime lives and links that archive.
//! Nothing happens on other targets or without those features.

use std::env;
use std::path::PathBuf;
use std::process::Command;

const ORT_FEATURES: [&str; 3] = [
    "CARGO_FEATURE_RERANK_TIER",
    "CARGO_FEATURE_NEURAL_EMBED",
    "CARGO_FEATURE_INJECTION_CLASSIFIER",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CC");

    let macos = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let ort = ORT_FEATURES.iter().any(|f| env::var_os(f).is_some());
    if !(macos && ort) {
        return;
    }

    let cc = env::var("CC").unwrap_or_else(|_| "cc".to_owned());
    let out = Command::new(&cc)
        .arg("--print-resource-dir")
        .output()
        .unwrap_or_else(|e| panic!("build.rs: could not run `{cc} --print-resource-dir`: {e}"));
    assert!(
        out.status.success(),
        "build.rs: `{cc} --print-resource-dir` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let resource_dir = String::from_utf8(out.stdout)
        .unwrap_or_else(|e| panic!("build.rs: `{cc} --print-resource-dir` printed non-UTF-8: {e}"));
    let darwin = PathBuf::from(resource_dir.trim())
        .join("lib")
        .join("darwin");
    assert!(
        darwin.join("libclang_rt.osx.a").is_file(),
        "build.rs: no libclang_rt.osx.a under {} — the ONNX Runtime prebuilt needs it to link",
        darwin.display()
    );

    println!("cargo:rustc-link-search=native={}", darwin.display());
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
}
