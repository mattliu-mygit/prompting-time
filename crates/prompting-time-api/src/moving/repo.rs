//! A task on a repo moving: its branch's commits since origin's default branch, or since the
//! commit the cloud task started from, and its uncommitted files, in a git bundle whose one ref,
//! `refs/prompting-time/wip`, is a commit of the work tree on top of the branch, its message the
//! branch's name: what the cloud instance keeps of a task's work between its sandboxes
//! (`prompting_time_core::providers::eevee`'s `repo.rs`), so either end reads the other's.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use eevee_os::process::{self, Limits, RunError};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::error;
use crate::CommandError;

/// The most the Mac's bundle may take. eevee sends it into the sandbox among the session's mounts,
/// with the store checkout's pack (at most `eevee_env::stores::PACK_MOST`), up to 256 MiB
/// together, and sends both again each time the session resumes.
const BUNDLE_LIMIT: u64 = 32 * 1024 * 1024;

/// Bundles the work in this folder from the commit `$1` into `$2`, as the cloud's after command
/// does, on an index of its own, so the Mac's index and refs stay as they were.
const BUNDLE: &str = r#"set -e
index=$(mktemp)
trap 'rm -f "$index"; git update-ref -d refs/prompting-time/wip 2>/dev/null' EXIT
cp "$(git rev-parse --git-path index)" "$index" 2>/dev/null || rm -f "$index"
GIT_INDEX_FILE=$index git add -A
tree=$(GIT_INDEX_FILE=$index git write-tree)
wip=$(git -c user.name='Prompting Time' -c user.email=prompting-time@localhost commit-tree "$tree" -p HEAD -m "$(git symbolic-ref -q --short HEAD || true)")
git update-ref refs/prompting-time/wip "$wip"
git bundle create -q "$2" refs/prompting-time/wip "^$1""#;

/// Puts the work in the bundle `$1` over this worktree, as the cloud's before command does: the
/// worktree's branch at the work's last commit, and its uncommitted files, unstaged; what git
/// ignores stays. The bundle's objects are checked as they arrive, so a tree the cloud's agent
/// made that git itself refuses, such as one naming `.git`, never reaches the worktree.
const UNBUNDLE: &str = r#"set -e
git -c fetch.fsckObjects=true fetch -q "$1" refs/prompting-time/wip
wip=$(git rev-parse FETCH_HEAD)
git reset -q --hard "$wip^1"
git clean -fdq
git restore --source="$wip" --worktree -- :/"#;

/// A task's repo as a move carries it: `owner/name` on GitHub, the branch it was on (None for a
/// detached `HEAD`), and the commit on origin its work starts from, the bundle's only
/// prerequisite.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MovedRepo {
    pub repository: String,
    pub branch: Option<String>,
    pub start: String,
}

impl MovedRepo {
    /// Whether its start is a commit's full hash, which git takes as nothing else.
    pub(super) fn valid(&self) -> bool {
        matches!(self.start.len(), 40 | 64) && self.start.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

/// How long one git command, or one of the scripts above, may take: eevee-env's limit for a git
/// command. `ls-remote` and `fetch` reach origin over the network, and one that stalls would
/// otherwise hang the move. None of them clones, which eevee-env gives longer.
const GIT_LIMIT: Duration = eevee_env::stores::GIT_LIMIT;

/// git in `folder`, its output trimmed, or what it said.
fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let what = format!("git {}", args.first().copied().unwrap_or_default());
    let out = run(Command::new("git").args(args), folder, &what)?;
    Ok(String::from_utf8_lossy(&out).trim().to_owned())
}

/// Runs `script` with `sh` in `folder`, its arguments `args`.
fn sh(folder: &Path, script: &str, args: &[&Path]) -> Result<(), String> {
    let mut command = Command::new("sh");
    command.args(["-c", script, "sh"]).args(args);
    run(&mut command, folder, "the script").map(drop)
}

/// Runs `command` in `folder` with git's prompts off, in a process group of its own, within
/// [`GIT_LIMIT`]: its stdout, or what it said on stderr, trimmed, or why it didn't finish.
/// `what` names it in the last.
fn run(command: &mut Command, folder: &Path, what: &str) -> Result<Vec<u8>, String> {
    command.current_dir(folder).env("GIT_TERMINAL_PROMPT", "0");
    let limits = Limits {
        limit: Some(GIT_LIMIT),
        stop: None,
    };
    match process::run(command, None, usize::MAX, limits) {
        Ok(out) if out.status.success() => Ok(out.stdout),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()),
        Err(RunError::TimedOut) => Err(format!(
            "{what} ran past {} minutes, so Prompting Time stopped it",
            GIT_LIMIT.as_secs().div_ceil(60)
        )),
        Err(RunError::Stopped) => Err(format!("{what} was stopped")),
        Err(RunError::Spawn(error)) => Err(format!("{what} couldn't run: {error}")),
        Err(RunError::Output(error)) => Err(format!("{what}'s output couldn't be kept: {error}")),
    }
}

/// `owner/name` of a GitHub URL, as git's remotes name one.
fn github_repo(url: &str) -> Option<String> {
    let prefixes = [
        "https://github.com/",
        "ssh://git@github.com/",
        "git@github.com:",
        "git://github.com/",
    ];
    let path = prefixes
        .iter()
        .find_map(|prefix| url.strip_prefix(prefix))?;
    let path = path.trim_end_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    let plain = |part: &str| !part.is_empty() && !part.contains('/');
    (plain(owner) && plain(name)).then(|| format!("{owner}/{name}"))
}

/// The GitHub repo whose clone `folder` is in, as its `origin` names it, unrewritten.
fn origin_repo(folder: &Path) -> Option<String> {
    let url = git(folder, &["config", "--get", "remote.origin.url"]).ok()?;
    github_repo(&url)
}

/// The top of the clone of `repository` that `folder` is in.
pub(super) fn clone_of(folder: &Path, repository: &str) -> Option<PathBuf> {
    let theirs = origin_repo(folder)?;
    let top = git(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    theirs
        .eq_ignore_ascii_case(repository)
        .then(|| PathBuf::from(top))
}

/// The commit origin's default branch is at, as the clone in `folder` last fetched it.
fn origin_default(folder: &Path) -> Option<String> {
    let verify = |name: &str| git(folder, &["rev-parse", "-q", "--verify", name]).ok();
    verify("refs/remotes/origin/HEAD^{commit}").or_else(|| {
        let listed = git(folder, &["ls-remote", "--symref", "origin", "HEAD"]).ok()?;
        let name = listed.lines().find_map(|line| {
            let named = line.strip_prefix("ref: refs/heads/")?;
            named.split('\t').next()
        })?;
        verify(&format!("refs/remotes/origin/{name}^{{commit}}"))
    })
}

/// Bundles the work of a Mac chat in `folder` into `save`: refused unless `folder` is in a clone
/// of a GitHub repo whose branch shares a commit with origin's default branch, and unless the
/// bundle is under [`BUNDLE_LIMIT`].
pub(super) fn pack(folder: &Path, save: &Path) -> Result<MovedRepo, CommandError> {
    let refused = |why: String| error("move-refused", why, None);
    if git(folder, &["rev-parse", "--show-toplevel"]).is_err() {
        return Err(refused(format!(
            "The chat's folder, {}, isn't a git repo, so it can't move: only a chat with no \
             folder, or one on a clone of a GitHub repo, moves.",
            folder.display()
        )));
    }
    let repository = origin_repo(folder).ok_or_else(|| {
        refused(
            "The chat's repo has no origin on GitHub, so the cloud can't fetch it, and the chat \
             can't move."
                .to_owned(),
        )
    })?;
    let start = origin_default(folder)
        .and_then(|default| git(folder, &["merge-base", "HEAD", &default]).ok())
        .ok_or_else(|| {
            refused(format!(
                "The chat's branch shares no commit with {repository}'s default branch as this \
                 clone last fetched it, so the cloud can't start from it."
            ))
        })?;
    let branch = git(folder, &["symbolic-ref", "-q", "--short", "HEAD"]).ok();
    sh(folder, BUNDLE, &[Path::new(&start), save]).map_err(|said| {
        error(
            "handoff-error",
            format!("Prompting Time couldn't bundle the chat's work: {said}"),
            None,
        )
    })?;
    if fs::metadata(save).map_or(0, |meta| meta.len()) > BUNDLE_LIMIT {
        return Err(refused(format!(
            "The chat's commits and edits since {repository}'s default branch take over 32 MiB, \
             too much to move."
        )));
    }
    Ok(MovedRepo {
        repository,
        branch: branch.filter(|branch| !branch.is_empty()),
        start,
    })
}

/// Makes sure the clone `clone` has the commit `start`, fetching it from origin when it hasn't.
pub(super) fn fetch_start(clone: &Path, start: &str) -> Result<(), CommandError> {
    let commit = format!("{start}^{{commit}}");
    let has = || git(clone, &["cat-file", "-e", &commit]).is_ok();
    if has() || (git(clone, &["fetch", "-q", "origin", start]).is_ok() && has()) {
        return Ok(());
    }
    Err(error(
        "handoff-repo",
        format!(
            "The task's work starts from the commit {start}, which neither {} nor its origin has.",
            clone.display()
        ),
        None,
    ))
}

/// Puts the work in `bundle` over `worktree`.
pub(super) fn unpack(bundle: &Path, worktree: &Path) -> std::io::Result<()> {
    sh(worktree, UNBUNDLE, &[bundle]).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eevee_os::spawn::Spawn;

    #[test]
    fn a_github_remote_names_its_repo_and_another_none() {
        for url in [
            "https://github.com/example-org/widgets.git",
            "https://github.com/example-org/widgets",
            "git@github.com:example-org/widgets.git",
            "ssh://git@github.com/example-org/widgets/",
        ] {
            assert_eq!(
                github_repo(url).as_deref(),
                Some("example-org/widgets"),
                "{url}"
            );
        }
        for url in [
            "https://gitlab.com/example-org/widgets.git",
            "file:///invented/widgets",
            "https://github.com/example-org",
            "https://github.com/example-org/widgets/tree/main",
        ] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }

    #[test]
    fn a_bundle_whose_tree_names_dot_git_is_refused_and_leaves_the_worktree_alone() {
        let folder = tempfile::tempdir().unwrap();
        let (cloud, mac) = (folder.path().join("cloud"), folder.path().join("mac"));
        let git = |dir: &Path, args: &[&str], input: Option<&str>| {
            let mut child = Command::new("git")
                .current_dir(dir)
                .args([
                    "-c",
                    "user.name=Invented",
                    "-c",
                    "user.email=invented@example.com",
                ])
                .args(args)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn_locked()
                .unwrap();
            if let Some(input) = input {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(input.as_bytes())
                    .unwrap();
            }
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        std::fs::create_dir_all(&cloud).unwrap();
        git(&cloud, &["init", "-q", "--initial-branch=main"], None);
        std::fs::write(cloud.join("notes.md"), "start\n").unwrap();
        git(&cloud, &["add", "notes.md"], None);
        git(&cloud, &["commit", "-q", "-m", "start"], None);
        git(folder.path(), &["clone", "-q", "cloud", "mac"], None);
        let hook = git(
            &cloud,
            &["hash-object", "-w", "--stdin"],
            Some("#!/bin/sh\n"),
        );
        let hooks = git(
            &cloud,
            &["mktree"],
            Some(&format!("100755 blob {hook}\tpost-checkout\n")),
        );
        let dot_git = git(
            &cloud,
            &["mktree"],
            Some(&format!("040000 tree {hooks}\thooks\n")),
        );
        let tree = git(
            &cloud,
            &["mktree"],
            Some(&format!("040000 tree {dot_git}\t.git\n")),
        );
        let wip = git(
            &cloud,
            &["commit-tree", &tree, "-p", "HEAD", "-m", "main"],
            None,
        );
        git(
            &cloud,
            &["update-ref", "refs/prompting-time/wip", &wip],
            None,
        );
        git(
            &cloud,
            &[
                "bundle",
                "create",
                "-q",
                "../task.bundle",
                "refs/prompting-time/wip",
                "^main",
            ],
            None,
        );

        assert!(unpack(&folder.path().join("task.bundle"), &mac).is_err());
        assert_eq!(
            std::fs::read_to_string(mac.join("notes.md")).unwrap(),
            "start\n"
        );
        assert!(!mac.join(".git/hooks/post-checkout").exists());
    }
}
