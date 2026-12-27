use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const FROZEN: [(&str, &str); 15] = [
    (
        "LICENSE",
        "a6625a82edf7b97e90ccd713c16fc6a3cee8cd8978752b638b34a488154cb0f1",
    ),
    (
        "fixtures/v1/deep-interview-legacy.json",
        "9e6f05e5c1590bd06c651920a49cffb1bb64d8b0c3528cacf15881a052369161",
    ),
    (
        "fixtures/v2/deep-interview-valid.json",
        "68d1502b3150ff40a5275f17496e5339738427cd83d7d1820f63ebe5a53507cd",
    ),
    (
        "suites/deep-interview-ambiguity.test.ts",
        "2638e2054a08af618fcd53761498181e58e37a45bf1f3fe45ae37ff151200c0c",
    ),
    (
        "suites/deep-interview-draft-cli.test.ts",
        "2716f6eb3ed7b635e7572ae7a2bebe56004edfe669f55f9834768ae9936548bc",
    ),
    (
        "suites/deep-interview-draft-consume.test.ts",
        "f044d0d191fa5550ca7b333ae5a76c129ecb746f07738523cd50edfd3a5f1484",
    ),
    (
        "suites/deep-interview-gate-redteam.test.ts",
        "b954735369ad20227fb02b0025408ef222a5eb323cb643baffa12245799c416b",
    ),
    (
        "suites/deep-interview-plaintext-gate-guard.test.ts",
        "38e185d3590ed3be18d9bf0f767be7114219ffad81ae0e6d4908ca8b5b06671a",
    ),
    (
        "suites/deep-interview-recorder.test.ts",
        "085add10b5e89d0231a250c06215a972e1f73be9db008d006c948bc23231f37a",
    ),
    (
        "suites/deep-interview-repair-cli.test.ts",
        "f9d7cedfd88acde5c369f2e5ed3ae9544a87ace164217bb613eb72a0e99322ec",
    ),
    (
        "suites/deep-interview-runtime.test.ts",
        "13c03525129fa87aa3cfe7693c91ffd5de369087089124b26fef7b865c585003",
    ),
    (
        "suites/deep-interview-skill-contract.test.ts",
        "cd950651c7f8bb57efed4bedeffee04e06a9728b0725becca75b93da04687981",
    ),
    (
        "suites/deep-interview-state-redteam.test.ts",
        "ea558e85691e803edf600dfa795883c115bc65760eb185627c2c6921694944e9",
    ),
    (
        "suites/deep-interview-state.test.ts",
        "0943e304fd25fa4e491d1c7201211b64461ccdab7edab3a15bcae6ce4595c4bd",
    ),
    (
        "suites/deep-interview-workflow-gates.test.ts",
        "22004657f0643b8f0da01fd0b58cf7ebe9570b0f91d0358f2173c536ca775114",
    ),
];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn the_oracle_corpus_is_the_frozen_one() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle");
    let mut found = Vec::new();
    files(&root, &mut found);
    let mut found: Vec<(String, String)> = found
        .into_iter()
        .map(|path| {
            let name = path.strip_prefix(&root).expect("inside");
            let digest = Sha256::digest(std::fs::read(&path).expect("read"));
            (name.to_str().expect("utf-8").into(), hex::encode(digest))
        })
        .filter(|(name, _)| name != "README.md")
        .collect();
    found.sort();
    let frozen: Vec<(String, String)> = FROZEN
        .iter()
        .map(|(name, digest)| (name.to_string(), digest.to_string()))
        .collect();
    assert_eq!(found, frozen);
}
