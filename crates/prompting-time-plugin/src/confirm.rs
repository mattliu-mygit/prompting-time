//! Confirm actions: Prompting Time runs one with `--print` to show the user the request it would
//! run, then again with `--expect <fingerprint>` once the user confirms that request. An action
//! takes the flag off its arguments with [`parse`], builds its request, and passes both to
//! [`confirm`], which saves and prints the request or says whether it may run it.
//!
//! Only Prompting Time's confirmation runs `--expect`: [`confirm`] refuses it unless the action's
//! parent process is Prompting Time. Prompting Time starts each action as its own child, and a
//! plugin's `bin/<name>` script must `exec` its binary, so the binary keeps Prompting Time as its
//! parent. An agent that runs the action from its shell is the parent instead, and is refused.
//! This stops an agent that runs the confirm path because a prompt, a PR's text, or its own
//! eagerness told it to. It can't stop one set on getting around it, since the agent runs as the
//! user: it could rebuild the plugin without the check, or do the action's work without the plugin.
//!
//! - **macOS:** the parent's code signature must be valid and satisfy
//!   `identifier "com.promptingtime.desktop" and anchor trusted`: Prompting Time's bundle id,
//!   signed with a certificate this Mac trusts for code signing, such as a self-signed one the
//!   user trusted. An ad hoc signature, which every unsigned build gets, has no certificate and is
//!   refused, so the installed app must be signed (`AGENTS.md`, "Install a new build").
//! - **Linux** (Prompting Time's cloud instance): the parent must run as root, be named as the
//!   server binary is, and, where this process may read its `/proc/<pid>/exe` (as root), be
//!   `/usr/local/bin/prompting-time-server`, the root-owned path `deploy/Dockerfile` installs it
//!   at. A plugin's own user can't read a root process's `exe`, so there the name and root stand
//!   for it: only root can start a root process from a file of that name. Nothing is read from
//!   the environment, which the caller sets.
//! - Elsewhere `--expect` is refused.
//!
//! A plugin's tests run `--expect` themselves: in a debug build, [`TEST_CONFIRM_VAR`] set to `1`
//! skips the parent check. A release build ignores it, so install plugins from release builds.

use std::io::{self, Write};
use std::path::{Component, Path};
use std::{fmt, fs};

use eevee_os::agent::{AGENT_VAR, started_by_agent};
use sha2::{Digest, Sha256};

/// The exit code that tells Prompting Time the request changed after the user confirmed it, so it
/// shows the new one and asks again.
pub const CHANGED_EXIT: i32 = 13;
/// Set to `1`, lets `--expect` run with any parent in a debug build, for a plugin's own tests.
/// Release builds ignore it.
pub const TEST_CONFIRM_VAR: &str = "PROMPTING_TIME_PLUGIN_TEST_CONFIRM";
/// The largest request Prompting Time shows in a confirmation.
pub const REQUEST_LIMIT_BYTES: usize = 1 << 20;

const PRINT: &str = "--print";
const EXPECT: &str = "--expect";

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
    /// `--expect` in a process Prompting Time didn't start, such as one run from a shell.
    NotFromPromptingTime,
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
            Refusal::NotFromPromptingTime => {
                write!(
                    f,
                    "only Prompting Time's confirmation runs this; nothing ran"
                )
            }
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
/// - `Expect` refuses in a process an agent started (`eevee_os::agent::started_by_agent`): only
///   the user confirms, in Prompting Time. An agent that unsets the variable first isn't stopped
///   by this. Then it refuses unless Prompting Time started this process (the module's docs say
///   how that is checked). Then `request` must be the request built again now, never read back
///   from the saved file, since a later preview may have replaced it; a match removes the file.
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
        Mode::Expect(_) if !from_prompting_time() => Err(Refusal::NotFromPromptingTime),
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

/// Whether this process's parent is Prompting Time, or, in a debug build, a test set
/// [`TEST_CONFIRM_VAR`].
fn from_prompting_time() -> bool {
    #[cfg(debug_assertions)]
    if std::env::var_os(TEST_CONFIRM_VAR).is_some_and(|value| value == "1") {
        return true;
    }
    is_prompting_time(std::os::unix::process::parent_id())
}

/// Prompting Time's bundle id, `identifier` in `src-tauri/tauri.conf.json`.
#[cfg(target_os = "macos")]
const BUNDLE_ID: &str = "com.promptingtime.desktop";

#[cfg(target_os = "macos")]
fn is_prompting_time(pid: u32) -> bool {
    signed_as(pid, BUNDLE_ID)
}

/// Whether the running process `pid` has a valid code signature with the identifier `id`, from a
/// certificate this Mac trusts for code signing.
#[cfg(target_os = "macos")]
fn signed_as(pid: u32, id: &str) -> bool {
    use security_framework::os::macos::code_signing::{
        Flags, GuestAttributes, SecCode, SecRequirement,
    };

    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    let Ok(requirement) =
        format!("identifier \"{id}\" and anchor trusted").parse::<SecRequirement>()
    else {
        return false;
    };
    let mut guest = GuestAttributes::new();
    guest.set_pid(pid);
    SecCode::copy_guest_with_attribues(None, &guest, Flags::NONE)
        .and_then(|code| code.check_validity(Flags::NONE, &requirement))
        .is_ok()
}

/// Where `deploy/Dockerfile` installs the server, which root owns.
#[cfg(target_os = "linux")]
const SERVER: &str = "/usr/local/bin/prompting-time-server";

#[cfg(target_os = "linux")]
fn is_prompting_time(pid: u32) -> bool {
    runs_server(pid, Path::new(SERVER))
}

/// Whether the process `pid` runs as root from the file `server`: its name, which the kernel takes
/// from the first 15 bytes of the file's name when it starts, is `server`'s, and so is its `exe`
/// where this process may read it. Another user's process can't read a root process's `exe`.
#[cfg(target_os = "linux")]
fn runs_server(pid: u32, server: &Path) -> bool {
    /// The most bytes of a file's name the kernel keeps as a process's name.
    const NAME_BYTES: usize = 15;

    let process = Path::new("/proc").join(pid.to_string());
    let Ok(status) = fs::read_to_string(process.join("status")) else {
        return false;
    };
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::trim)
    };
    let root = field("Uid:").is_some_and(|ids| ids.split_whitespace().all(|id| id == "0"));
    let name = server
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| &name.as_bytes()[..name.len().min(NAME_BYTES)]);
    let named = name.is_some_and(|name| field("Name:").map(str::as_bytes) == Some(name));
    root && named
        && match fs::read_link(process.join("exe")) {
            Ok(exe) => exe == server,
            Err(error) => error.kind() == io::ErrorKind::PermissionDenied,
        }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn is_prompting_time(_pid: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_harness_is_not_prompting_time() {
        assert!(!is_prompting_time(std::os::unix::process::parent_id()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_process_is_prompting_time_only_when_signed_with_its_identifier() {
        use eevee_os::spawn::Spawn;

        // sleep is signed by Apple, whose certificate this Mac trusts, as com.apple.sleep.
        let mut sleep = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn_locked()
            .unwrap();
        let signed = signed_as(sleep.id(), "com.apple.sleep");
        let as_prompting_time = is_prompting_time(sleep.id());
        sleep.kill().unwrap();
        sleep.wait().unwrap();
        assert!(signed);
        assert!(!as_prompting_time);
        // An ad hoc signature, which a test binary has, has no certificate to trust.
        let test_binary = std::env::current_exe().unwrap();
        let name = test_binary.file_name().unwrap().to_str().unwrap();
        assert!(!signed_as(std::process::id(), name));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_is_the_server_only_when_root_runs_it_from_the_servers_file() {
        use std::os::unix::fs::MetadataExt;

        let me = std::process::id();
        let root = fs::metadata("/proc/self").unwrap().uid() == 0;
        assert_eq!(
            runs_server(me, &std::env::current_exe().unwrap()),
            root,
            "this process runs from its own file, so it passes only as root"
        );
        assert!(!runs_server(me, Path::new(SERVER)));
        assert!(!is_prompting_time(1));
    }
}
