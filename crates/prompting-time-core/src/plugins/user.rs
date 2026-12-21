//! On the cloud instance each plugin runs as a Linux user of its own (Matt, 2026-12-21), so it can't
//! read the server's secrets in `/proc/<pid>/environ`, its database, another plugin's state, or the
//! upgrade socket's folder. PT gives each plugin a uid as it installs it, from `FIRST_UID` up, kept
//! in its install record; runs every command of the plugin as that uid through eevee's
//! `user::as_user`, once `user::apart_check`, run from root, has shown the uid is kept apart; and
//! runs none of them while it hasn't. The plugin owns its folder, its state folder, and its home;
//! the folders on the way to them are traverse-only (0711), and the server's other files are its
//! own alone (0700 and 0600). The Mac runs plugins as its own user, as before.

use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::providers::child_path;

/// The first plugin's uid: above the ids images give their own users (1000 and up) and eevee's
/// agent user (10001), so a plugin owns nothing of theirs.
pub(crate) const FIRST_UID: u32 = 20001;
/// How long `kept_apart`'s check may take; it waits at most about 5 s for its own process.
const CHECK_LIMIT: Duration = Duration::from_secs(60);

/// The user a plugin's commands run as, and the home they get.
#[derive(Clone, Debug)]
pub(crate) struct PluginUser {
    pub(crate) uid: u32,
    pub(crate) home: PathBuf,
}

/// Whether the user `uid` is kept apart from root's processes and files here, from eevee's check
/// run as root from `/`, with this process's whole environment, secrets included; else why not.
pub(crate) async fn kept_apart(uid: u32) -> Result<(), String> {
    let argv = eevee::user::apart_check(uid);
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .current_dir("/")
        .env("PATH", child_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let code = match tokio::time::timeout(CHECK_LIMIT, command.status()).await {
        Ok(Ok(status)) => status.code().unwrap_or(-1),
        Ok(Err(error)) => return Err(format!("uid {uid}'s check couldn't run: {error}")),
        Err(_) => {
            return Err(format!(
                "uid {uid}'s check took longer than {} s",
                CHECK_LIMIT.as_secs()
            ));
        }
    };
    eevee::user::apart_refusal(uid, code).map_or(Ok(()), Err)
}

/// Makes `folder` traverse-only (0711) and keeps its entries from plugin users: each of `readable`,
/// files plugins may read, becomes 0644, each entry on the way to one of `passages` or `readable`
/// traverse-only, and every other one the server's alone (0700, or 0600 for a file). Links keep
/// their modes, which nothing reads, and whatever they point to is sealed where it is.
pub(crate) fn seal(folder: &Path, passages: &[&Path], readable: &[&Path]) -> io::Result<()> {
    fs::set_permissions(folder, Permissions::from_mode(0o711))?;
    let ways = || {
        let folders = readable.iter().filter_map(|file| file.parent());
        passages.iter().copied().chain(folders)
    };
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        let mode = if kind.is_file() && readable.contains(&path.as_path()) {
            0o644
        } else if ways().any(|way| way.starts_with(&path)) {
            0o711
        } else if kind.is_dir() {
            0o700
        } else if kind.is_symlink() {
            continue;
        } else {
            0o600
        };
        fs::set_permissions(&path, Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Lets plugin users read `file`, which the server has just written, such as eevee's config, which
/// a save that creates it makes 0600 in a 0700 folder under the server's umask: the file becomes
/// 0644 and its folder traverse-only. Its folder's other entries were sealed as the host started.
pub(crate) fn let_read(file: &Path) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::set_permissions(folder, Permissions::from_mode(0o711))?;
    }
    fs::set_permissions(file, Permissions::from_mode(0o644))
}

/// Gives `path` and everything in it to `uid`, never following a link, deepest first: the plugin
/// can't enter a folder whose contents are still being given, so it can't swap one for a link.
pub(crate) fn give(path: &Path, uid: u32) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        for entry in fs::read_dir(path)? {
            give(&entry?.path(), uid)?;
        }
    }
    lchown(path, Some(uid), Some(uid))
}

/// Makes `folder` a folder of `uid`'s alone (0700), creating it when it's missing. Refuses a link
/// or a file there, which its parent, the server's, doesn't let a plugin put.
pub(crate) fn own_folder(folder: &Path, uid: u32) -> io::Result<()> {
    match fs::symlink_metadata(folder) {
        Ok(metadata) if !metadata.is_dir() => {
            return Err(io::Error::other(format!(
                "{} isn't a folder",
                folder.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(folder)?,
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    lchown(folder, Some(uid), Some(uid))?;
    fs::set_permissions(folder, Permissions::from_mode(0o700))
}

/// Whether `file`, opened by PT for the plugin of user `uid`, such as a page file or its progress,
/// is the plugin's own: a link or hard link the plugin made to the server's file is not. Any file
/// is, on the Mac.
pub(crate) fn is_own(file: &File, uid: Option<u32>) -> bool {
    uid.is_none_or(|uid| file.metadata().is_ok_and(|metadata| metadata.uid() == uid))
}

/// Gives the file PT opened for a command's output to its user, so the command can open it again
/// as `/dev/stdout`, as eevee's switch does for a pipe.
pub(crate) fn give_output(file: &File, uid: Option<u32>) -> io::Result<()> {
    match uid {
        Some(uid) => std::os::unix::fs::fchown(file, Some(uid), Some(uid)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealing_leaves_the_way_to_the_passages_and_keeps_the_rest_private() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let plugins = data.join("plugins");
        let state = data.join("xdg/state");
        fs::create_dir_all(&plugins).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::create_dir(data.join("eevee")).unwrap();
        fs::write(data.join("prompting-time.sqlite3"), "invented").unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, "invented").unwrap();
        fs::set_permissions(&outside, Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&outside, data.join("link")).unwrap();

        seal(&data, &[&plugins, &state], &[]).unwrap();

        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o7777;
        assert_eq!(mode(&data), 0o711);
        assert_eq!(mode(&plugins), 0o711);
        assert_eq!(
            mode(&data.join("xdg")),
            0o711,
            "on the way to the state home"
        );
        assert_eq!(mode(&data.join("eevee")), 0o700);
        assert_eq!(mode(&data.join("prompting-time.sqlite3")), 0o600);
        assert_eq!(mode(&outside), 0o644, "a link isn't followed");
    }

    #[test]
    fn sealing_lets_plugins_read_only_the_readable_file_in_its_folder() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let eevee = data.join("eevee");
        fs::create_dir_all(&eevee).unwrap();
        let config = eevee.join("config.toml");
        let sibling = eevee.join("other.toml");
        for (file, mode) in [(&config, 0o600), (&sibling, 0o644)] {
            fs::write(file, "invented").unwrap();
            fs::set_permissions(file, Permissions::from_mode(mode)).unwrap();
        }
        fs::set_permissions(&eevee, Permissions::from_mode(0o700)).unwrap();

        seal(&data, &[], &[&config]).unwrap();
        seal(&eevee, &[], &[&config]).unwrap();

        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o7777;
        assert_eq!(mode(&data), 0o711);
        assert_eq!(mode(&eevee), 0o711);
        assert_eq!(mode(&config), 0o644);
        assert_eq!(mode(&sibling), 0o600);
    }

    /// Making it the user's needs root, which the integration test `plugin_users` has.
    #[test]
    fn an_own_folder_is_never_a_link_or_a_file() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("state");
        fs::create_dir(&folder).unwrap();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        let file = root.path().join("file");
        fs::write(&file, "invented").unwrap();
        for path in [&link, &file] {
            let error = own_folder(path, FIRST_UID).unwrap_err();
            assert!(error.to_string().contains("isn't a folder"), "{error}");
        }
    }

    #[test]
    fn only_a_file_of_the_plugins_user_is_its_own() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        fs::write(&path, "invented").unwrap();
        let file = File::open(&path).unwrap();
        let uid = file.metadata().unwrap().uid();
        assert!(is_own(&file, None));
        assert!(is_own(&file, Some(uid)));
        assert!(!is_own(&file, Some(uid + 1)));
    }
}
