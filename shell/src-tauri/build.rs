fn main() {
    if let Ok(rpath) = std::env::var("DEP_SHELLNATIVEKIT_RPATH") {
        println!("cargo::rustc-link-arg=-Wl,-rpath,{rpath}");
    }
    tauri_build::build()
}
