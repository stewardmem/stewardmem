use std::path::Path;
use std::process::Command;

pub fn brain(store: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brain"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("BRAIN_") {
            cmd.env_remove(name);
        }
    }
    cmd.env("HOME", store.parent().expect("a store sits in a folder"))
        .env("BRAIN_DB_PATH", store)
        .env("BRAIN_URL", "http://127.0.0.1:9");
    cmd
}
