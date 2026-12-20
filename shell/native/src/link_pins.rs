use std::path::Path;

#[test]
fn the_build_script_says_exactly_this() {
    assert_eq!(
        crate::link::lines(Path::new("/staged")),
        [
            "cargo::rerun-if-changed=/staged/libShellNativeKit.a",
            "cargo::rustc-link-search=native=/staged",
            "cargo::rustc-link-lib=static=ShellNativeKit",
            "cargo::rustc-link-arg=-Wl,-rpath,/usr/lib/swift",
            "cargo::metadata=rpath=/usr/lib/swift",
        ]
    );
}

#[test]
fn unsafe_stays_in_the_one_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let word = ["un", "safe"].concat();
    let mut holders = Vec::new();
    let mut read = 0;
    let sources = std::fs::read_dir(root.join("src")).unwrap();
    for path in sources
        .map(|f| f.unwrap().path())
        .chain([root.join("build.rs")])
    {
        let text = std::fs::read_to_string(&path).unwrap();
        read += 1;
        let used = text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|token| *token == word)
            .count();
        if used > 0 {
            holders.push((path.file_name().unwrap().to_owned(), used));
        }
    }
    assert!(read >= 5, "read {read} files");
    let names: Vec<_> = holders
        .iter()
        .map(|(name, _)| name.to_str().unwrap())
        .collect();
    assert_eq!(names, ["ffi.rs"]);
    let lib = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert!(lib.contains(&format!("#![deny({word}_code)]")));
    assert_eq!(lib.matches(&format!("#[allow({word}_code)]")).count(), 1);
}
