//! A small program for a test to start.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `text` to `path` as a program that can be started at once.
///
/// A child process does the writing. Linux refuses to start a file that any
/// process holds open for writing ("Text file busy"), and a process that another
/// test starts at that moment inherits the handles this one has open.
pub fn write_program(path: &Path, text: &str) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"cat > "$0" && chmod 755 "$0""#])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("a shell to write the program");
    let mut input = writer.stdin.take().expect("its input");
    input.write_all(text.as_bytes()).expect("the program text");
    drop(input);
    assert!(writer.wait().expect("the shell ends").success(), "{path:?}");
}
