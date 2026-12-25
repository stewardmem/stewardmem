use std::path::Path;

#[path = "src/link.rs"]
mod link;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let staged = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src-tauri/binaries/native");
    for line in link::lines(&staged) {
        println!("{line}");
    }
    if !staged.join("libShellNativeKit.a").exists() {
        println!("cargo::error=native_kit_not_staged: run node shell/scripts/native.mjs stage");
    }
}
