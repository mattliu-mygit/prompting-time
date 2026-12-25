use std::env;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use tokio::process::Command;

/// Variables of this process's environment that no provider command gets, added by
/// `withhold_from_providers`. Process-wide because every adapter builds its commands through the
/// free function `provider_command`, and a process runs one host.
static WITHHELD: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Keeps `names` out of the environment of every provider command built from now on.
pub fn withhold_from_providers(names: &[&'static str]) {
    let mut withheld = WITHHELD.lock().unwrap_or_else(PoisonError::into_inner);
    for name in names {
        if !withheld.contains(name) {
            withheld.push(name);
        }
    }
}

/// The variables `withhold_from_providers` named.
pub fn withheld() -> Vec<&'static str> {
    WITHHELD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Builds a provider command with desktop CLI/runtime locations added to its child-only PATH and
/// without the variables `withhold_from_providers` named.
pub fn provider_command(binary: impl AsRef<OsStr>) -> Command {
    command_with_environment(
        binary,
        env::var_os("PATH").as_deref(),
        env::var_os("HOME").as_deref(),
    )
}

/// The child-only PATH that `provider_command` gives the CLIs it starts. Plugin commands get the
/// same PATH, and prerequisite checks search it. The desktop app makes it its own PATH as it
/// starts, so what reads the process's PATH, such as eevee-chat's model lists, finds the same CLIs;
/// applied to itself it gives itself back.
pub fn child_path() -> OsString {
    path_with_environment(
        env::var_os("PATH").as_deref(),
        env::var_os("HOME").as_deref(),
    )
}

fn command_with_environment(
    binary: impl AsRef<OsStr>,
    inherited_path: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Command {
    let mut command = Command::new(binary);
    command.env("PATH", path_with_environment(inherited_path, home));
    for name in withheld() {
        command.env_remove(name);
    }
    command
}

fn path_with_environment(inherited_path: Option<&OsStr>, home: Option<&OsStr>) -> OsString {
    let candidates = env::split_paths(inherited_path.unwrap_or_default())
        .chain(home.map(|home| PathBuf::from(home).join(".local/bin")))
        .chain(
            [
                // Homebrew links its `go` here too (in /usr/local/bin on Intel Macs).
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
                // Where Go's installer from go.dev puts `go`; a terminal adds it after the system
                // directories, from /etc/paths.d/go.
                "/usr/local/go/bin",
            ]
            .map(PathBuf::from),
        )
        // Where `go install` puts programs such as gopls when neither GOBIN nor GOPATH is set. One
        // installed under a GOBIN or GOPATH set elsewhere is found only through the inherited PATH;
        // ask `go env GOBIN GOPATH` here if such installations need finding too.
        .chain(home.map(|home| PathBuf::from(home).join("go/bin")));
    let mut paths = Vec::new();
    for path in candidates {
        // Never resolve PATH entries against a conversation's working directory. HOME may also
        // contain a separator that cannot be represented as a single PATH entry.
        if path.is_absolute() && env::join_paths([&path]).is_ok() && !paths.contains(&path) {
            paths.push(path);
        }
    }
    env::join_paths(paths).expect("PATH entries were validated")
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::spawn::TokioSpawn;

    fn child_path(command: &Command) -> Vec<PathBuf> {
        let path = command
            .as_std()
            .get_envs()
            .find_map(|(key, value)| (key == "PATH").then_some(value))
            .flatten()
            .unwrap();
        env::split_paths(path).collect()
    }

    fn executable(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn inherited_absolute_paths_keep_precedence_and_are_deduplicated() {
        let command = command_with_environment(
            "provider",
            Some(OsStr::new(
                "/custom tools/bin:/usr/bin:/custom tools/bin:/opt/homebrew/bin",
            )),
            Some(OsStr::new("/example home")),
        );
        assert_eq!(
            child_path(&command),
            [
                "/custom tools/bin",
                "/usr/bin",
                "/opt/homebrew/bin",
                "/example home/.local/bin",
                "/usr/local/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
                "/usr/local/go/bin",
                "/example home/go/bin",
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn the_child_path_keeps_the_cli_locations_and_gives_itself_back() {
        // A Mac app opened from the Finder starts with this bare PATH.
        let home = Some(OsStr::new("/example home"));
        let once = path_with_environment(Some(OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin")), home);
        let entries: Vec<PathBuf> = env::split_paths(&once).collect();
        for expected in [
            "/example home/.local/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
        ] {
            assert!(
                entries.contains(&PathBuf::from(expected)),
                "{expected} in {once:?}"
            );
        }
        assert_eq!(path_with_environment(Some(&once), home), once);
    }

    #[test]
    fn go_locations_follow_the_system_directories_as_in_a_terminal() {
        // A terminal adds /usr/local/go/bin after the system directories, from /etc/paths.d/go,
        // and the shell's own startup file then adds ~/go/bin, where `go install` puts gopls.
        let command = command_with_environment("provider", None, Some(OsStr::new("/example home")));
        assert_eq!(
            child_path(&command),
            [
                "/example home/.local/bin",
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
                "/usr/local/go/bin",
                "/example home/go/bin",
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn inherited_go_locations_keep_their_inherited_place() {
        let command = command_with_environment(
            "provider",
            Some(OsStr::new(
                "/example home/go/bin:/usr/local/go/bin:/usr/bin",
            )),
            Some(OsStr::new("/example home")),
        );
        assert_eq!(
            child_path(&command),
            [
                "/example home/go/bin",
                "/usr/local/go/bin",
                "/usr/bin",
                "/example home/.local/bin",
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn empty_relative_entries_and_invalid_home_are_excluded() {
        for home in [None, Some(""), Some("relative home"), Some("/invalid:home")] {
            let command = command_with_environment(
                "./explicit-provider",
                Some(OsStr::new(":relative/bin:.:/usr/bin::../bin")),
                home.map(OsStr::new),
            );
            assert_eq!(
                child_path(&command),
                [
                    "/usr/bin",
                    "/opt/homebrew/bin",
                    "/usr/local/bin",
                    "/bin",
                    "/usr/sbin",
                    "/sbin",
                    "/usr/local/go/bin",
                ]
                .map(PathBuf::from)
            );
            assert_eq!(command.as_std().get_program(), "./explicit-provider");
        }
    }

    #[tokio::test]
    async fn minimal_path_discovers_home_cli_with_spaces() {
        let directory = tempfile::Builder::new()
            .prefix("provider home ")
            .tempdir()
            .unwrap();
        executable(
            &directory
                .path()
                .join(".local/bin/prompting-time-test-provider"),
            "#!/bin/sh\nprintf 'home-provider\\n'\n",
        );
        let output = command_with_environment(
            "prompting-time-test-provider",
            Some(OsStr::new("/usr/bin:/bin")),
            Some(directory.path().as_os_str()),
        )
        .output_locked()
        .await
        .expect("home CLI should be discoverable");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"home-provider\n");
    }

    #[tokio::test]
    async fn minimal_path_discovers_go_install_tool_in_home() {
        // The PATH macOS gives an app opened from the Finder or the Dock.
        let directory = tempfile::Builder::new()
            .prefix("go home ")
            .tempdir()
            .unwrap();
        executable(
            &directory.path().join("go/bin/prompting-time-test-gopls"),
            "#!/bin/sh\nprintf 'go-install-tool\\n'\n",
        );
        let output = command_with_environment(
            "prompting-time-test-gopls",
            Some(OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin")),
            Some(directory.path().as_os_str()),
        )
        .output_locked()
        .await
        .expect("a program `go install` put in ~/go/bin should be discoverable");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"go-install-tool\n");
    }

    #[tokio::test]
    async fn absolute_cli_finds_shebang_runtime_in_child_path() {
        let directory = tempfile::Builder::new()
            .prefix("runtime home ")
            .tempdir()
            .unwrap();
        let binary = directory.path().join("separate installation/provider");
        executable(&binary, "#!/usr/bin/env prompting-time-test-runtime\n");
        executable(
            &directory
                .path()
                .join(".local/bin/prompting-time-test-runtime"),
            "#!/bin/sh\nprintf 'runtime:%s\\n' \"$2\"\n",
        );
        let output = command_with_environment(
            &binary,
            Some(OsStr::new("/usr/bin:/bin")),
            Some(directory.path().as_os_str()),
        )
        .arg("argument with spaces")
        .output_locked()
        .await
        .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"runtime:argument with spaces\n");
    }

    #[tokio::test]
    async fn inherited_installation_wins_over_home_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let preferred = directory.path().join("preferred tools");
        let name = "prompting-time-test-provider";
        executable(&preferred.join(name), "#!/bin/sh\nprintf 'preferred\\n'\n");
        executable(
            &directory.path().join(".local/bin").join(name),
            "#!/bin/sh\nprintf 'fallback\\n'\n",
        );
        let output = command_with_environment(
            name,
            Some(preferred.as_os_str()),
            Some(directory.path().as_os_str()),
        )
        .output_locked()
        .await
        .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"preferred\n");
    }

    #[tokio::test]
    async fn missing_executable_remains_not_found() {
        let directory = tempfile::tempdir().unwrap();
        let error = command_with_environment(
            "prompting-time-test-provider-not-installed",
            None,
            Some(directory.path().as_os_str()),
        )
        .output_locked()
        .await
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }
}
