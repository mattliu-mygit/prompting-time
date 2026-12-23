//! Confirm actions: Prompting Time runs one with `--print` to show the user the request it would
//! run, then again with `--expect <fingerprint>` once the user confirms that request.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

/// The exit code that tells Prompting Time the request changed after the user confirmed it, so it
/// shows the new one and asks again.
pub const CHANGED_EXIT: i32 = 13;
/// The largest request Prompting Time shows in a confirmation.
pub const REQUEST_LIMIT_BYTES: usize = 1 << 20;

/// `--print` or `--expect <fingerprint>`, which the plugin parses from its own arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Mode {
    Print,
    Expect(String),
}

#[derive(Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The request is saved for the user to confirm; the action must change nothing else.
    Printed,
    /// The user confirmed this request; the action may run it.
    Confirmed,
}

#[derive(Debug)]
pub enum Refusal {
    TooLarge {
        bytes: usize,
    },
    /// The request is not the one the user confirmed; exit with `CHANGED_EXIT`.
    Changed,
    Io(io::Error),
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// The SHA-256 of `text` in lowercase hex.
pub fn fingerprint(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

/// With `Mode::Print`, saves `text` in `request_file`, which must be inside the plugin's state
/// folder with no whitespace in its path, and writes its path to `out`, then `fingerprint: <hex>`
/// as the last line. With `Mode::Expect`, `text` must be the request built again now, never read
/// back from the saved file, since a later preview may have replaced it; a match removes the file.
pub fn confirm(
    request_file: &Path,
    text: &str,
    mode: &Mode,
    out: &mut impl Write,
) -> Result<Outcome, Refusal> {
    if text.len() > REQUEST_LIMIT_BYTES {
        return Err(Refusal::TooLarge { bytes: text.len() });
    }
    match mode {
        Mode::Print => {
            eevee_os::fs::write_atomic(request_file, text.as_bytes())?;
            writeln!(out, "{}", request_file.display())?;
            writeln!(out, "fingerprint: {}", fingerprint(text))?;
            Ok(Outcome::Printed)
        }
        Mode::Expect(expected) if *expected == fingerprint(text) => {
            let _ = fs::remove_file(request_file);
            Ok(Outcome::Confirmed)
        }
        Mode::Expect(_) => Err(Refusal::Changed),
    }
}
