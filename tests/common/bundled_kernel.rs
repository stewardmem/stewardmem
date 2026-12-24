use std::path::Path;
use std::process::Command;

pub fn bundled_kernel() -> Command {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bundled-kernel");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_brain-server"));
    cmd.env_clear()
        .env("HOME", scratch.join("home"))
        .env("BRAIN_DATA_ROOT", &scratch)
        .env("BRAIN_DB_PATH", scratch.join("nobody-named-this.db"))
        .env("BIND_PORT", "9");
    cmd
}
