use eevee_os::spawn::Spawn;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `body` to `path` as an executable through `sh`, so this process never holds `path` open
/// for writing: a child another test thread forks meanwhile would inherit it, and Linux refuses to
/// run a file held open for writing ("Text file busy").
pub fn executable(path: &Path, body: &str) {
    let mut sh = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn_locked()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}
