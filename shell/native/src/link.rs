use std::path::Path;

const RPATH: &str = "/usr/lib/swift";

pub fn lines(staged: &Path) -> [String; 5] {
    let dir = staged.display();
    [
        format!("cargo::rerun-if-changed={dir}/libShellNativeKit.a"),
        format!("cargo::rustc-link-search=native={dir}"),
        "cargo::rustc-link-lib=static=ShellNativeKit".into(),
        format!("cargo::rustc-link-arg=-Wl,-rpath,{RPATH}"),
        format!("cargo::metadata=rpath={RPATH}"),
    ]
}
