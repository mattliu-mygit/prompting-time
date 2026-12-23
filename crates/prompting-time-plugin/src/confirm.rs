//! Confirm actions: Prompting Time runs one with `--print` to show the user the request it would
//! run, then again with `--expect <fingerprint>` once the user confirms that request. An action
//! takes the flag off its arguments with [`parse`], builds its request, and passes both to
//! [`confirm`], which saves and prints the request or says whether it may run it.

use std::io::{self, Write};
use std::path::{Component, Path};
use std::{env, fmt, fs};

use sha2::{Digest, Sha256};

/// The exit code that tells Prompting Time the request changed after the user confirmed it, so it
/// shows the new one and asks again.
pub const CHANGED_EXIT: i32 = 13;
/// The largest request Prompting Time shows in a confirmation.
pub const REQUEST_LIMIT_BYTES: usize = 1 << 20;

const PRINT: &str = "--print";
const EXPECT: &str = "--expect";

/// The variable eevee-chat sets in the environment of every agent it starts, which the agent's
/// own commands inherit (`eevee_chat::AGENT_VAR`).
const AGENT_VAR: &str = "EEVEE_CHAT_AGENT";

/// `--print` or `--expect <fingerprint>`, which [`parse`] takes off an action's arguments.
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

/// Why a confirm action runs nothing. Its `Display` is the reason for stderr; exit with
/// [`CHANGED_EXIT`] on [`Refusal::Changed`], else with another nonzero code.
#[derive(Debug)]
pub enum Refusal {
    /// The arguments don't end with the flag as Prompting Time adds it, or hold a flag elsewhere.
    Arguments(String),
    /// The request file isn't one Prompting Time can find in the state folder.
    RequestFile(String),
    /// `--expect` in a process an agent started.
    StartedByAgent,
    TooLarge {
        bytes: usize,
    },
    /// The request is not the one the user confirmed.
    Changed,
    Io(io::Error),
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Arguments(why) | Refusal::RequestFile(why) => write!(f, "{why}; nothing ran"),
            Refusal::StartedByAgent => write!(
                f,
                "an agent started this ({AGENT_VAR} is set), and only the user confirms this \
                 action, in Prompting Time; nothing ran"
            ),
            Refusal::TooLarge { bytes } => write!(
                f,
                "the request is {bytes} bytes, more than the 1 MiB Prompting Time shows in a \
                 confirmation; nothing ran"
            ),
            Refusal::Changed => {
                write!(f, "the request changed after it was confirmed; nothing ran")
            }
            Refusal::Io(error) => write!(f, "can't save or show the request: {error}"),
        }
    }
}

impl std::error::Error for Refusal {}

/// The SHA-256 of `text` in lowercase hex.
pub fn fingerprint(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

/// Takes the flag Prompting Time adds off the end of `args`, an action's arguments: `--print`, or
/// `--expect` and a fingerprint of 64 lowercase hex digits. Prompting Time adds it last and never
/// passes either flag elsewhere, so `args` must not hold one elsewhere, in full or as
/// `--flag=value`. An option of the action that takes a value therefore can't take the flag as
/// its value, and the action's own parser, given what is left, never sees a flag.
pub fn parse(args: &mut Vec<String>) -> Result<Mode, Refusal> {
    let mode = match args.as_slice() {
        [.., flag, value] if flag == EXPECT => {
            if !is_fingerprint(value) {
                return Err(Refusal::Arguments(format!(
                    "{EXPECT} takes a fingerprint of 64 lowercase hex digits, not {value:?}"
                )));
            }
            let mode = Mode::Expect(value.clone());
            args.truncate(args.len() - 2);
            mode
        }
        [.., flag] if flag == PRINT => {
            args.pop();
            Mode::Print
        }
        _ => {
            return Err(Refusal::Arguments(format!(
                "a confirm action's arguments end with {PRINT} or {EXPECT} <fingerprint>"
            )));
        }
    };
    let flag = |arg: &String| {
        [PRINT, EXPECT].iter().any(|flag| {
            arg.strip_prefix(flag)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
        })
    };
    if let Some(arg) = args.iter().find(|arg| flag(arg)) {
        return Err(Refusal::Arguments(format!(
            "the arguments hold {arg:?} before the last one, which Prompting Time never sends"
        )));
    }
    Ok(mode)
}

/// For `mode`, with `request` the text the action would run:
///
/// - `Print` saves `request` in `request_file`, a path inside the plugin's state folder `state`
///   and relative to it, making its folders, writes the file's path to `out`, then
///   `fingerprint: <hex>` as the last line.
/// - `Expect` refuses in a process an agent started, which `EEVEE_CHAT_AGENT` marks: only the user
///   confirms, in Prompting Time. An agent that unsets the variable first isn't stopped by this.
///   Then `request` must be the request built again now, never read back from the saved file,
///   since a later preview may have replaced it; a match removes the file.
///
/// Prompting Time reads the path up to the next whitespace, so a path that holds whitespace, or
/// isn't UTF-8 or absolute, is refused, as is a `request_file` that would leave `state`.
pub fn confirm(
    mode: &Mode,
    request: &str,
    state: &Path,
    request_file: &Path,
    out: &mut impl Write,
) -> Result<Outcome, Refusal> {
    if request.len() > REQUEST_LIMIT_BYTES {
        return Err(Refusal::TooLarge {
            bytes: request.len(),
        });
    }
    let mut parts = request_file.components().peekable();
    if parts.peek().is_none() || !parts.all(|part| matches!(part, Component::Normal(_))) {
        return Err(Refusal::RequestFile(format!(
            "the request file {} is not a path inside the state folder, relative to it",
            request_file.display()
        )));
    }
    let path = state.join(request_file);
    let shown = path
        .to_str()
        .filter(|path| Path::new(path).is_absolute() && !path.contains(char::is_whitespace));
    let Some(shown) = shown else {
        return Err(Refusal::RequestFile(format!(
            "Prompting Time can't read back the request file {}: its path must be absolute \
             UTF-8 with no whitespace",
            path.display()
        )));
    };
    match mode {
        Mode::Print => {
            eevee_os::fs::write_atomic(&path, request.as_bytes(), 0o600)?;
            writeln!(out, "{shown}")?;
            writeln!(out, "fingerprint: {}", fingerprint(request))?;
            Ok(Outcome::Printed)
        }
        Mode::Expect(_) if started_by_agent() => Err(Refusal::StartedByAgent),
        Mode::Expect(expected) if *expected == fingerprint(request) => {
            let _ = fs::remove_file(&path);
            Ok(Outcome::Confirmed)
        }
        Mode::Expect(_) => Err(Refusal::Changed),
    }
}

fn is_fingerprint(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether an agent eevee-chat started runs this process, or one of its commands does.
fn started_by_agent() -> bool {
    env::var_os(AGENT_VAR).is_some()
}
