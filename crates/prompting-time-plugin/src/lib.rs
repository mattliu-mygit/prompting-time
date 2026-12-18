//! The plugin side of Prompting Time's plugin contract (`docs/plugin-contract.md`), for plugins
//! written in Rust: the state folder, confirm actions, the run lock, progress lines, status format
//! 2, and the schemas plugins write to.

use std::path::{Path, PathBuf};
use std::{env, fs, io};

pub mod confirm;
pub mod progress;
pub mod run_lock;
pub mod schemas;
pub mod status;

/// The plugin's state folder, `$XDG_STATE_HOME/<name>`, else `~/.local/state/<name>`, as Prompting
/// Time finds it. None without an absolute XDG_STATE_HOME or HOME.
pub fn state_dir(name: &str) -> Option<PathBuf> {
    let absolute = |variable| {
        env::var_os(variable)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/state")))
        .map(|home| home.join(name))
}

/// Writes `text` to a temporary file beside `path`, then renames it over `path`, so a reader such
/// as Prompting Time never sees half of it.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let written = fs::write(&temporary, text).and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}
