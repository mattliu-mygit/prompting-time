//! The Forge key the cloud instance keeps for its CoreWeave provider and for the plugins whose
//! manifest asks for it (`needs_forge_key`), set in its Settings → Execution (Matt, 2026-12-21).
//! It is a key of its own, not the instance's `PT_FORGE_KEY`, so it can be revoked without touching
//! the instance. The provider's `set-key` stores only in the macOS Keychain, so the instance keeps
//! it in a file only root reads and passes it as `WANDB_API_KEY`, which the provider reads first.
//! The Mac keeps no file: its provider reads the Keychain, and its plugins get nothing.

use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// The provider whose key the file holds: eevee's CoreWeave provider.
pub const PROVIDER: &str = "coreweave";
/// The variable the provider, and a plugin that asks, read the key from.
pub const VARIABLE: &str = "WANDB_API_KEY";

/// The key in `file`, or None when there is none.
pub fn read(file: &Path) -> Option<String> {
    let key = fs::read_to_string(file).ok()?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

/// Puts `key` in `file` (mode 0600) in a folder of this process's user alone (0700), in place of
/// any key there, with one rename.
pub fn write(file: &Path, key: &str) -> io::Result<()> {
    let folder = file
        .parent()
        .ok_or_else(|| io::Error::other("the key file has no folder"))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    fs::set_permissions(folder, Permissions::from_mode(0o700))?;
    let new = file.with_extension("new");
    match fs::remove_file(&new) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    written.write_all(format!("{key}\n").as_bytes())?;
    written.sync_all()?;
    fs::rename(&new, file)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn a_written_key_is_its_users_alone_and_replaces_the_last() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("data/secrets/forge-key");
        assert_eq!(read(&file), None);
        write(&file, "invented-key-1").unwrap();
        write(&file, "invented-key-2").unwrap();
        assert_eq!(read(&file).as_deref(), Some("invented-key-2"));
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o7777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
        fs::write(&file, " \n").unwrap();
        assert_eq!(read(&file), None, "a blank file holds no key");
    }
}
