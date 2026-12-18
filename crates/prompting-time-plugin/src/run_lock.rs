//! The run lock a running start command holds: `<state folder>/run.lock/pid`, a folder holding the
//! command's process ID. `mkdir` is atomic, so of two copies started at once only one makes it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, io, thread};

const DIR: &str = "run.lock";
/// How long `take` waits for the pid of a lock another copy is making, 20 times 50 ms.
const PID_WAIT: Duration = Duration::from_millis(50);

/// Whether `command`, a command line as `ps` prints it, runs `program`: whether it holds `program`
/// as a whole word or as the last component of a path, such as `/bin/sh /plugins/x/bin/whooper-run`
/// for a script whose interpreter is argv0. `ps` joins the arguments with spaces, so a path that
/// holds a space cannot be told from two words; this matches it anyway, and also matches a command
/// that only names the program's path as an argument, such as an editor open on it.
pub fn runs_program(command: &str, program: &str) -> bool {
    command.match_indices(program).any(|(start, _)| {
        let before = command[..start].chars().next_back();
        let after = command[start + program.len()..].chars().next();
        matches!(before, None | Some('/' | ' ')) && matches!(after, None | Some(' '))
    })
}

/// The process holding `<state>/run.lock`: the process its pid file names, when that ID is above 1
/// and the process is alive and runs `program`, the file name of the manifest's `start[0]`. A lock
/// outlives a `kill -9`, and its process ID can later belong to any program.
pub fn holder(state: &Path, program: &str) -> Option<u32> {
    let pid = pid_in(&state.join(DIR)).filter(|&pid| pid > 1)?;
    let output = Command::new("/bin/ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    runs_program(String::from_utf8_lossy(&output.stdout).trim(), program).then_some(pid)
}

/// The run lock this process holds; dropping it removes the lock while its pid is still ours.
#[derive(Debug)]
pub struct RunLock {
    dir: PathBuf,
}

impl Drop for RunLock {
    fn drop(&mut self) {
        if pid_in(&self.dir) == Some(std::process::id()) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

#[derive(Debug)]
pub enum TakeError {
    /// A live process running the start program holds the lock.
    Held(u32),
    /// Another copy took the stale lock over first.
    Raced,
    Io(io::Error),
}

impl From<io::Error> for TakeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Takes `<state>/run.lock` for this process, making `state` when missing, and takes over a stale
/// lock: one whose process ended or runs another program than `program`. The pid is written last,
/// so a lock without one may still be in the making; `take` waits up to a second for it. A lock
/// that already names this process, such as after an exec, stays ours.
///
/// Two copies that find the same stale lock without a pid can both take it, since the second
/// removes the first's new lock before its pid is written. That needs a copy killed while making
/// the lock and two starts within a second of each other; guard the takeover with a flock if
/// plugins ever start copies that close together.
pub fn take(state: &Path, program: &str) -> Result<RunLock, TakeError> {
    fs::create_dir_all(state)?;
    let dir = state.join(DIR);
    let me = std::process::id();
    if let Err(error) = fs::create_dir(&dir) {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error.into());
        }
        let mut found = pid_in(&dir);
        for _ in 0..20 {
            if found.is_some() {
                break;
            }
            thread::sleep(PID_WAIT);
            found = pid_in(&dir);
        }
        if found != Some(me) {
            if let Some(pid) = holder(state, program) {
                return Err(TakeError::Held(pid));
            }
            if pid_in(&dir) == found {
                let _ = fs::remove_dir_all(&dir);
            }
            match fs::create_dir(&dir) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(TakeError::Raced);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
    crate::write_atomic(&dir.join("pid"), &format!("{me}\n"))?;
    Ok(RunLock { dir })
}

fn pid_in(dir: &Path) -> Option<u32> {
    fs::read_to_string(dir.join("pid"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_runs_a_program_only_as_a_whole_path_component() {
        for (command, runs) in [
            ("/bin/sh /plugins/fake-agent/bin/fake-run", true),
            (
                "/bin/bash -e /Library/Application Support/plugins/x/bin/fake-run --once",
                true,
            ),
            ("/plugins/fake-agent/bin/fake-run", true),
            ("fake-run", true),
            ("/bin/sh fake-run", true),
            ("/bin/sh /plugins/fake-agent/bin/fake-runner", false),
            ("/bin/sh -c sleep 30 fake-run-helper", false),
            ("/usr/bin/vim notes-fake-run", false),
            ("/usr/bin/python3 -m fake_run", false),
            ("/bin/sleep 30 --fake-run", false),
            ("", false),
        ] {
            assert_eq!(runs_program(command, "fake-run"), runs, "{command:?}");
        }
    }
}
