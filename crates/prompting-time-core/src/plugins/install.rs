//! Installing a plugin: download a release archive with curl, check its SHA-256, unpack it with
//! tar, check its manifest, move it into the plugins folder, and record where it came from. Each
//! plugin `<name>` keeps its files in `<plugins folder>/<name>/` (a folder install keeps them where
//! they are) and PT's record of it in `<plugins folder>/<name>.json`, which on the cloud instance
//! holds the uid of the plugin's user (`user.rs`).

use std::collections::BTreeSet;
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio::sync::watch;

use super::manifest::{self, Manifest, ManifestError, Need};
use super::run::run_to_end;
use super::user::{self, FIRST_UID};
use super::{PluginError, PluginHostConfig, PluginSource};
use crate::providers::child_path;

/// Downloads and unpacked archives wait here until they are installed; PT empties it when it opens.
pub(crate) const STAGING_DIR: &str = ".staging";
/// The largest release archive PT downloads, or takes uploaded from the Mac. Whooper's is about
/// 4 MB.
pub const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// The most an unpacked archive may hold; Whooper's checkout, more than its release holds, is about
/// 16 MB in about 500 files. tar has no limit of its own, so PT checks after unpacking, which bounds
/// what stays installed but not the space an archive takes while it unpacks; its SHA-256, which the
/// user gives, already says which archive the user means to install.
const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_UNPACKED_ENTRIES: usize = 100_000;

/// One installed plugin as PT recorded and read it.
#[derive(Clone, Debug)]
pub(crate) struct Installed {
    pub(crate) source: PluginSource,
    pub(crate) folder: PathBuf,
    pub(crate) manifest: Manifest,
    pub(crate) settings_schema: String,
    /// The uid of the plugin's own user, on the cloud instance.
    pub(crate) uid: Option<u32>,
    /// Why PT couldn't read the files of a plugin with a user as that user's, such as after a
    /// restore lost their owner: `manifest` then only names it, and none of its commands runs.
    pub(crate) unreadable: Option<ManifestError>,
    /// The needs the user allowed, each from the origin it was allowed for.
    pub(crate) grants: Vec<Grant>,
}

impl Installed {
    /// Whether the plugin asks for `need` and the user allowed it for where it now comes from.
    pub(crate) fn allowed(&self, need: Need) -> bool {
        let origin = origin(&self.source);
        self.manifest.needs().contains(&need)
            && self
                .grants
                .iter()
                .any(|grant| grant.need == need && grant.origin == origin)
    }
}

/// The user's yes to one of a plugin's needs (`Manifest::needs`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub need: Need,
    /// Where the plugin came from when the user allowed it (`origin`): the same name installed
    /// from elsewhere asks again.
    pub origin: String,
    /// When the user allowed it, in milliseconds since 1970.
    pub granted_at: i64,
    /// When the plugin last used it, in milliseconds since 1970, to the minute: for
    /// `machine_storage`, its last request the storage helper allowed. Kept in the record, so a
    /// restart keeps it whatever the helper's log holds.
    pub last_used: Option<i64>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    source: PluginSource,
    folder: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uid: Option<u32>,
    grants: Vec<Grant>,
}

/// Where a plugin comes from, for its grants: a release's site and the first two folders of its
/// URL's path, read as a URL with `.` and `..` resolved, as curl resolves them, such as
/// `https://github.com/example-org/widgets` for a GitHub release asset, so each version of a
/// repository's releases shares it; any archive, which names no source; and a folder by its path.
pub(crate) fn origin(source: &PluginSource) -> String {
    match source {
        PluginSource::Release { url, .. } => {
            let Ok(parsed) = url::Url::parse(url) else {
                return format!("the URL {url}");
            };
            let mut folders: Vec<&str> = parsed
                .path_segments()
                .map(Iterator::collect)
                .unwrap_or_default();
            // The file's own name, which changes with each version.
            folders.pop();
            folders.truncate(2);
            let site = &parsed[..url::Position::BeforePath];
            if folders.is_empty() {
                site.to_owned()
            } else {
                format!("{site}/{}", folders.join("/"))
            }
        }
        PluginSource::Archive { .. } => "an archive".to_owned(),
        PluginSource::Folder { path } => format!("the folder {}", path.display()),
    }
}

/// For installing `new` over `replaced`: the needs to ask the user about, and the grants the new copy
/// records, given `access`, the needs the user allows (None: not asked yet). A copy from the same
/// origin keeps the grants of the one it replaces, and asks only about needs its predecessor didn't
/// declare, so one the user refused isn't asked again on each update (Settings → Access allows it
/// later, `PluginHost::allow_access`); from another origin, it keeps none and asks about all.
pub(crate) fn grants(
    new: &Installed,
    replaced: Option<&Installed>,
    access: Option<&BTreeSet<Need>>,
) -> (Vec<Need>, Vec<Grant>) {
    let origin = origin(&new.source);
    let needs = new.manifest.needs();
    let same = replaced.filter(|old| self::origin(&old.source) == origin);
    let mut grants: Vec<Grant> = same
        .map(|old| {
            old.grants
                .iter()
                .filter(|grant| grant.origin == origin && needs.contains(&grant.need))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let answered = same.map(|old| old.manifest.needs()).unwrap_or_default();
    let granted = |grants: &[Grant], need: Need| grants.iter().any(|grant| grant.need == need);
    let asks = needs
        .iter()
        .copied()
        .filter(|need| !answered.contains(need) && !granted(&grants, *need))
        .collect();
    if let Some(allowed) = access {
        let now = now();
        for need in needs.intersection(allowed).copied() {
            if !granted(&grants, need) {
                grants.push(Grant {
                    need,
                    origin: origin.clone(),
                    granted_at: now,
                    last_used: None,
                });
            }
        }
    }
    (asks, grants)
}

/// Now, in milliseconds since 1970, as grants record it.
pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

/// The uid a record holds, read from any record that names one.
#[derive(Deserialize)]
struct RecordedUid {
    uid: Option<u32>,
}

/// A plugin checked and ready to install: unpacked in the staging folder, or a folder install
/// checked in place.
pub(crate) struct Prepared {
    pub(crate) installed: Installed,
    /// The staging folder that holds the download and the unpacked files, deleted when dropped.
    _work: Option<WorkFolder>,
}

struct WorkFolder(PathBuf);

impl Drop for WorkFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Every plugin whose record and files PT can read. A plugin whose files no longer fit, such as a
/// development folder with a broken manifest, is left out until it is installed again; one with a
/// user stays, `unreadable`, so the list says why it doesn't run. So does a plugin whose record PT
/// can't read, such as one a build that wrote fewer fields left: it names the record as its folder
/// and source, and none of its commands runs until it is installed again.
pub(crate) fn load_records(plugins_dir: &Path) -> Vec<Installed> {
    let Ok(entries) = fs::read_dir(plugins_dir) else {
        return Vec::new();
    };
    let mut installed = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".json"))
        else {
            continue;
        };
        let read = fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).map_err(|e| e.to_string()));
        let record = match read {
            Ok(record) => record,
            Err(why) => {
                let Some(manifest) = Manifest::unreadable(name) else {
                    continue;
                };
                let error = ManifestError(format!(
                    "PT can't read its record {}: {why}; install it again",
                    path.display()
                ));
                installed.push(Installed {
                    source: PluginSource::Folder { path: path.clone() },
                    folder: path,
                    manifest,
                    settings_schema: "{}".to_owned(),
                    uid: None,
                    unreadable: Some(error),
                    grants: Vec::new(),
                });
                continue;
            }
        };
        let (manifest, settings_schema, unreadable) =
            match manifest::load(&record.folder, record.uid) {
                Ok((manifest, schema)) if manifest.name == name => (manifest, schema, None),
                Err(error) if record.uid.is_some() => {
                    let Some(manifest) = Manifest::unreadable(name) else {
                        continue;
                    };
                    let error = ManifestError(format!("{error}; install it again"));
                    (manifest, "{}".to_owned(), Some(error))
                }
                _ => continue,
            };
        let grants = record.grants;
        installed.push(Installed {
            source: record.source,
            folder: record.folder,
            manifest,
            settings_schema,
            uid: record.uid,
            unreadable,
            grants,
        });
    }
    installed
}

/// The uid of plugin `name`'s user: the one its record holds, so a replacement keeps it, else one
/// above every uid a record holds, from `FIRST_UID`. PT never deletes a record, so no uid goes to
/// a second plugin; an uninstall would have to keep the highest uid somewhere.
fn uid_for(plugins_dir: &Path, name: &str) -> Result<u32, PluginError> {
    let recorded = |path: &Path| {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<RecordedUid>(&bytes).ok())
            .and_then(|record| record.uid)
    };
    if let Some(uid) = recorded(&plugins_dir.join(format!("{name}.json"))) {
        return Ok(uid);
    }
    let entries = fs::read_dir(plugins_dir).map_err(|source| PluginError::Io {
        context: format!("could not read {}", plugins_dir.display()),
        source,
    })?;
    let highest = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .filter_map(|path| recorded(&path))
        .max();
    highest
        .map_or(Some(FIRST_UID), |uid| uid.max(FIRST_UID - 1).checked_add(1))
        .filter(|uid| *uid < u32::MAX)
        .ok_or_else(|| PluginError::InvalidRequest("Every plugin uid is taken.".to_owned()))
}

/// Gives `installed` its user's uid and its folder to that user alone (0700).
fn take_user(plugins_dir: &Path, installed: &mut Installed) -> Result<(), PluginError> {
    let name = &installed.manifest.name;
    let uid = uid_for(plugins_dir, name)?;
    user::give(&installed.folder, uid)
        .and_then(|()| fs::set_permissions(&installed.folder, Permissions::from_mode(0o700)))
        .map_err(|source| PluginError::Io {
            context: format!("could not give {name}'s files to its user, uid {uid}"),
            source,
        })?;
    installed.uid = Some(uid);
    Ok(())
}

/// Gives a plugin installed before plugins had users its own, and records it. The caller leaves
/// out a folder install, whose folder isn't PT's to give.
pub(crate) fn adopt(plugins_dir: &Path, installed: &mut Installed) -> Result<(), PluginError> {
    take_user(plugins_dir, installed)?;
    write_record(plugins_dir, installed)
}

/// Fetches, checks, and unpacks `source` without touching what is installed.
pub(crate) async fn prepare(
    config: &PluginHostConfig,
    source: PluginSource,
    quitting: watch::Receiver<bool>,
) -> Result<Prepared, PluginError> {
    let staging = config.plugins_dir.join(STAGING_DIR);
    match source {
        PluginSource::Release { .. } | PluginSource::Archive { .. } => {
            let unpacked = fetch_and_unpack(&config.downloader, &staging, source, quitting).await?;
            let (manifest, settings_schema) = manifest::load(&unpacked.folder, None)?;
            Ok(Prepared {
                installed: Installed {
                    source: unpacked.source,
                    folder: unpacked.folder,
                    manifest,
                    settings_schema,
                    uid: None,
                    unreadable: None,
                    grants: Vec::new(),
                },
                _work: Some(unpacked.work),
            })
        }
        PluginSource::Folder { path } => {
            absolute(&path)?;
            let folder = path.canonicalize().map_err(|source| PluginError::Io {
                context: format!("could not open {}", path.display()),
                source,
            })?;
            // PT replaces and deletes folders under its plugins folder, so a development folder
            // must live elsewhere.
            if config
                .plugins_dir
                .canonicalize()
                .is_ok_and(|plugins_dir| folder.starts_with(plugins_dir))
            {
                return Err(PluginError::InvalidRequest(
                    "A plugin folder to run in place must be outside Prompting Time's plugins folder."
                        .to_owned(),
                ));
            }
            let (manifest, settings_schema) = manifest::load(&folder, None)?;
            Ok(Prepared {
                installed: Installed {
                    source: PluginSource::Folder { path },
                    folder,
                    manifest,
                    settings_schema,
                    uid: None,
                    unreadable: None,
                    grants: Vec::new(),
                },
                _work: None,
            })
        }
    }
}

/// Installs a prepared plugin in place of any plugin of the same name, whose process the caller
/// has stopped. With `users`, the plugin gets its user, whose files are given to it while they're
/// still in the staging folder, out of its reach.
pub(crate) fn commit(
    plugins_dir: &Path,
    prepared: Prepared,
    users: bool,
) -> Result<Installed, PluginError> {
    // The work folder holds what is being installed, so it is deleted only after the move below.
    let Prepared {
        mut installed,
        _work: _work_folder,
    } = prepared;
    if users {
        take_user(plugins_dir, &mut installed)?;
    }
    let name = &installed.manifest.name;
    let owned = plugins_dir.join(name);
    remove_owned_folder(plugins_dir, &owned)?;
    if !matches!(installed.source, PluginSource::Folder { .. }) {
        fs::rename(&installed.folder, &owned).map_err(|source| PluginError::Io {
            context: format!("could not move {name} into {}", plugins_dir.display()),
            source,
        })?;
        installed.folder = owned;
    }
    write_record(plugins_dir, &installed)?;
    Ok(installed)
}

pub(crate) fn write_record(plugins_dir: &Path, installed: &Installed) -> Result<(), PluginError> {
    let name = &installed.manifest.name;
    let record = serde_json::to_vec_pretty(&Record {
        source: installed.source.clone(),
        folder: installed.folder.clone(),
        uid: installed.uid,
        grants: installed.grants.clone(),
    })
    .expect("a plugin record serializes");
    let record_path = plugins_dir.join(format!("{name}.json"));
    let temporary = plugins_dir.join(format!("{name}.json.tmp"));
    fs::write(&temporary, record)
        .and_then(|()| fs::rename(&temporary, &record_path))
        .map_err(|source| PluginError::Io {
            context: format!("could not record {name}'s install"),
            source,
        })
}

/// A release archive fetched, checked against its SHA-256, and unpacked into a work folder of the
/// staging folder, which is deleted when this is dropped.
pub(crate) struct Unpacked {
    /// The source with its SHA-256 as PT checked it: lowercase, without spaces.
    pub(crate) source: PluginSource,
    /// The one folder the archive holds.
    pub(crate) folder: PathBuf,
    work: WorkFolder,
}

/// Downloads a release with `downloader` or reads an archive on this Mac, checks its SHA-256, and
/// unpacks it into a new work folder of `staging`, refusing an archive that doesn't hold exactly
/// one folder or unpacks to more than PT installs. A folder source is refused: it has nothing to
/// fetch or check.
pub(crate) async fn fetch_and_unpack(
    downloader: &Path,
    staging: &Path,
    source: PluginSource,
    quitting: watch::Receiver<bool>,
) -> Result<Unpacked, PluginError> {
    match source {
        PluginSource::Release { url, sha256 } => {
            let sha256 = checked_sha256(&sha256)?;
            if !url.starts_with("https://") {
                return Err(PluginError::InvalidRequest(
                    "A release archive's URL must start with https://.".to_owned(),
                ));
            }
            check_release_path(&url)?;
            let work = work_folder(staging)?;
            let archive = work.0.join("archive");
            download(downloader, &url, &archive, staging, quitting.clone()).await?;
            let folder = unpack(&archive, &sha256, &work.0, staging, quitting).await?;
            Ok(Unpacked {
                source: PluginSource::Release { url, sha256 },
                folder,
                work,
            })
        }
        PluginSource::Archive { path, sha256 } => {
            let sha256 = checked_sha256(&sha256)?;
            absolute(&path)?;
            let work = work_folder(staging)?;
            let folder = unpack(&path, &sha256, &work.0, staging, quitting).await?;
            Ok(Unpacked {
                source: PluginSource::Archive { path, sha256 },
                folder,
                work,
            })
        }
        PluginSource::Folder { .. } => Err(PluginError::InvalidRequest(
            "Install from a release URL or an archive file, each with its SHA-256.".to_owned(),
        )),
    }
}

/// Refuses a release URL whose path reading it as a URL changes, such as one with `.` or `..`
/// segments, a backslash, or a character that needs escaping: the grants a release keeps go by its
/// origin (`origin`), so the path curl fetches and the one the origin names must be the same.
fn check_release_path(url: &str) -> Result<(), PluginError> {
    let refused = || {
        PluginError::InvalidRequest(
            "A release archive's URL must be a plain https URL, without . or .. folders, backslashes, or characters that need escaping.".to_owned(),
        )
    };
    let parsed = url::Url::parse(url).map_err(|_| refused())?;
    let after_scheme = url.strip_prefix("https://").ok_or_else(refused)?;
    let path_and_rest = after_scheme
        .find(['/', '\\'])
        .map_or("", |at| &after_scheme[at..]);
    let path = path_and_rest.split(['?', '#']).next().unwrap_or_default();
    if path != parsed.path() {
        return Err(refused());
    }
    Ok(())
}

fn checked_sha256(sha256: &str) -> Result<String, PluginError> {
    let sha256 = sha256.trim().to_ascii_lowercase();
    if super::is_sha256_hex(&sha256) {
        Ok(sha256)
    } else {
        Err(PluginError::InvalidRequest(
            "The SHA-256 must be 64 hexadecimal digits.".to_owned(),
        ))
    }
}

fn absolute(path: &Path) -> Result<(), PluginError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(PluginError::InvalidRequest(format!(
            "{} is not an absolute path.",
            path.display()
        )))
    }
}

fn work_folder(staging: &Path) -> Result<WorkFolder, PluginError> {
    let path = staging.join(uuid::Uuid::now_v7().to_string());
    fs::create_dir(&path).map_err(|source| PluginError::Io {
        context: format!("could not create {}", path.display()),
        source,
    })?;
    Ok(WorkFolder(path))
}

async fn download(
    downloader: &Path,
    url: &str,
    destination: &Path,
    staging: &Path,
    quitting: watch::Receiver<bool>,
) -> Result<(), PluginError> {
    let mut command = Command::new(downloader);
    command
        .env("PATH", child_path())
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "30",
            "--max-time",
            "600",
            "--max-filesize",
        ])
        .arg(MAX_ARCHIVE_BYTES.to_string())
        .arg("--output")
        .arg(destination)
        .arg(url);
    let finished = run_to_end(command, staging, quitting, None).await?;
    if finished.status.success() {
        Ok(())
    } else {
        Err(PluginError::Download(failure_text(
            &finished.stderr,
            finished.status,
        )))
    }
}

/// Checks the archive's SHA-256, unpacks it into `work`, and returns the one folder it holds.
async fn unpack(
    archive: &Path,
    expected: &str,
    work: &Path,
    staging: &Path,
    quitting: watch::Receiver<bool>,
) -> Result<PathBuf, PluginError> {
    let hashed = archive.to_path_buf();
    let actual = tokio::task::spawn_blocking(move || sha256_file(&hashed))
        .await
        .map_err(|_| PluginError::Io {
            context: format!("could not read {}", archive.display()),
            source: io::Error::other("the hashing task stopped"),
        })?
        .map_err(|source| PluginError::Io {
            context: format!("could not read {}", archive.display()),
            source,
        })?;
    if actual != expected {
        return Err(PluginError::ChecksumMismatch {
            expected: expected.to_owned(),
            actual,
        });
    }
    let target = work.join("unpacked");
    fs::create_dir(&target).map_err(|source| PluginError::Io {
        context: format!("could not create {}", target.display()),
        source,
    })?;
    // macOS's bsdtar refuses entries with absolute paths or `..`, and writing through symlinks,
    // unless it is given -P.
    let mut command = Command::new("tar");
    command
        .env("PATH", child_path())
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&target);
    let finished = run_to_end(command, staging, quitting, None).await?;
    if !finished.status.success() {
        return Err(PluginError::Archive(failure_text(
            &finished.stderr,
            finished.status,
        )));
    }
    check_unpacked_size(&target, MAX_UNPACKED_BYTES, MAX_UNPACKED_ENTRIES)?;
    single_folder(&target)
}

/// Refuses an unpacked archive that holds more than `max_bytes` in its files or more than
/// `max_entries` files, folders, and links. Links are counted, not followed.
fn check_unpacked_size(root: &Path, max_bytes: u64, max_entries: usize) -> Result<(), PluginError> {
    let io_error = |source| PluginError::Io {
        context: format!("could not read {}", root.display()),
        source,
    };
    let (mut bytes, mut entries) = (0u64, 0usize);
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let metadata = entry.metadata().map_err(io_error)?;
            entries += 1;
            if metadata.is_dir() {
                folders.push(entry.path());
            } else if metadata.is_file() {
                bytes = bytes.saturating_add(metadata.len());
            }
            if bytes > max_bytes || entries > max_entries {
                return Err(PluginError::Archive(format!(
                    "it unpacks to more than {} MiB or {max_entries} files, the most Prompting Time installs",
                    max_bytes / 1024 / 1024
                )));
            }
        }
    }
    Ok(())
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

/// A release archive holds one folder, such as `whooper-0.1.0/`, with the plugin's files.
fn single_folder(target: &Path) -> Result<PathBuf, PluginError> {
    let entries: Vec<_> = fs::read_dir(target)
        .map_err(|source| PluginError::Io {
            context: format!("could not read {}", target.display()),
            source,
        })?
        .collect::<Result<_, _>>()
        .map_err(|source| PluginError::Io {
            context: format!("could not read {}", target.display()),
            source,
        })?;
    match entries.as_slice() {
        [entry] if entry.file_type().is_ok_and(|kind| kind.is_dir()) => Ok(entry.path()),
        _ => Err(PluginError::Archive(
            "the archive must hold exactly one folder, with the plugin's files in it".to_owned(),
        )),
    }
}

/// Deletes `<plugins folder>/<name>`, the copy of an archive install, which only PT writes to.
fn remove_owned_folder(plugins_dir: &Path, owned: &Path) -> Result<(), PluginError> {
    if !owned.exists() {
        return Ok(());
    }
    // Moving it aside first means a delete that fails partway leaves nothing half deleted at the
    // plugin's path.
    let aside = plugins_dir
        .join(STAGING_DIR)
        .join(format!("replaced-{}", uuid::Uuid::now_v7()));
    fs::rename(owned, &aside).map_err(|source| PluginError::Io {
        context: format!("could not replace {}", owned.display()),
        source,
    })?;
    let _ = fs::remove_dir_all(&aside);
    Ok(())
}

fn failure_text(stderr: &[u8], status: std::process::ExitStatus) -> String {
    let text = String::from_utf8_lossy(stderr).trim().to_owned();
    if text.is_empty() {
        match status.code() {
            Some(code) => format!("exited with code {code}"),
            None => "stopped by a signal".to_owned(),
        }
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_keeps_its_uid_and_a_new_one_gets_one_above_every_recorded_uid() {
        let plugins = tempfile::tempdir().unwrap();
        let record = |name: &str, uid: Option<u32>| {
            let record = Record {
                source: PluginSource::Release {
                    url: format!("https://example.invalid/{name}.tar.gz"),
                    sha256: "0".repeat(64),
                },
                folder: plugins.path().join(name),
                uid,
                grants: Vec::new(),
            };
            fs::write(
                plugins.path().join(format!("{name}.json")),
                serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
        };
        assert_eq!(uid_for(plugins.path(), "first").unwrap(), FIRST_UID);
        // A record from the Mac, which holds no uid, writes none.
        record("mac", None);
        let text = fs::read_to_string(plugins.path().join("mac.json")).unwrap();
        assert!(!text.contains("uid"), "{text}");
        assert_eq!(uid_for(plugins.path(), "first").unwrap(), FIRST_UID);

        record("first", Some(FIRST_UID));
        record("third", Some(FIRST_UID + 2));
        assert_eq!(uid_for(plugins.path(), "first").unwrap(), FIRST_UID);
        assert_eq!(uid_for(plugins.path(), "third").unwrap(), FIRST_UID + 2);
        assert_eq!(uid_for(plugins.path(), "new").unwrap(), FIRST_UID + 3);
        // A record whose manifest PT can no longer read still holds its uid.
        fs::write(plugins.path().join("broken.json"), r#"{"uid": 20009}"#).unwrap();
        assert_eq!(uid_for(plugins.path(), "new").unwrap(), FIRST_UID + 9);
        fs::write(plugins.path().join("last.json"), r#"{"uid": 4294967294}"#).unwrap();
        assert!(
            uid_for(plugins.path(), "new").is_err(),
            "u32::MAX is no uid"
        );
    }

    /// `examples/plugin-record.example.json` reads as the record `load_records` reads, and holds
    /// exactly what `write_record` writes: no key PT would ignore, and a grant for where the
    /// plugin comes from.
    #[test]
    fn the_example_record_is_the_record_pt_writes() {
        let text = include_str!("../../../../examples/plugin-record.example.json");
        let record: Record = serde_json::from_str(text).unwrap();
        assert_eq!(
            serde_json::to_value(&record).unwrap(),
            serde_json::from_str::<serde_json::Value>(text).unwrap()
        );
        assert!(matches!(record.source, PluginSource::Release { .. }));
        assert_eq!(record.grants.len(), 1);
        assert_eq!(record.grants[0].origin, origin(&record.source));
    }

    #[test]
    fn an_unpacked_archive_over_the_size_or_entry_limit_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("plugin-0.1.0");
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::write(folder.join("bin/run"), vec![b'x'; 600]).unwrap();
        fs::write(folder.join("README"), vec![b'x'; 400]).unwrap();
        std::os::unix::fs::symlink("/dev/zero", folder.join("zero")).unwrap();

        // plugin-0.1.0, bin, bin/run, README, and zero: five entries holding 1000 bytes; the link
        // counts as an entry and its target is not read.
        check_unpacked_size(root.path(), 1000, 5).unwrap();
        for (max_bytes, max_entries) in [(999, 5), (1000, 4)] {
            assert!(
                matches!(
                    check_unpacked_size(root.path(), max_bytes, max_entries),
                    Err(PluginError::Archive(message)) if message.contains("the most Prompting Time installs")
                ),
                "{max_bytes} bytes, {max_entries} entries"
            );
        }
    }

    /// A plugin `name` at `version` from `url`, asking for `needs`, allowed `grants`.
    fn plugin(url: &str, version: &str, needs: &[&str], grants: Vec<Grant>) -> Installed {
        let manifest = serde_json::json!({
            "manifest_version": 1, "name": "cleaner", "title": "Cleaner", "version": version,
            "description": "Invented.", "start": ["bin/run"], "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 }, "settings": "settings.json",
            "actions": [], "needs": needs
        });
        Installed {
            source: PluginSource::Release {
                url: url.to_owned(),
                sha256: "0".repeat(64),
            },
            folder: PathBuf::from("/invented"),
            manifest: Manifest::parse(manifest.to_string().as_bytes()).unwrap(),
            settings_schema: "{}".to_owned(),
            uid: None,
            unreadable: None,
            grants,
        }
    }

    const RELEASES: &str = "https://github.com/example-org/cleaner/releases/download";

    #[test]
    fn a_release_s_origin_is_its_repository_and_each_version_shares_it() {
        let origin = |url: &str| {
            super::origin(&PluginSource::Release {
                url: url.to_owned(),
                sha256: String::new(),
            })
        };
        assert_eq!(
            origin(&format!("{RELEASES}/v0.3.0/cleaner-0.3.0.tar.gz")),
            "https://github.com/example-org/cleaner"
        );
        assert_eq!(
            origin(&format!(
                "{RELEASES}/v0.4.0/cleaner-0.4.0.tar.gz?download=1"
            )),
            "https://github.com/example-org/cleaner"
        );
        assert_eq!(
            origin("https://example.test/cleaner.tar.gz"),
            "https://example.test"
        );
        assert_ne!(
            origin("https://github.com/someone-else/cleaner/releases/download/v1/c.tar.gz"),
            "https://github.com/example-org/cleaner"
        );
        // `..` resolved as curl resolves it, which fetches the other repository's asset.
        assert_eq!(
            origin(
                "https://github.com/example-org/cleaner/../../someone-else/cleaner/releases/download/v1/c.tar.gz"
            ),
            "https://github.com/someone-else/cleaner"
        );
        assert_eq!(
            origin("https://GitHub.com/example-org/cleaner/releases/download/v1/c.tar.gz"),
            "https://github.com/example-org/cleaner"
        );
    }

    #[test]
    fn a_release_url_whose_path_a_url_reader_changes_is_refused() {
        for url in [
            "https://github.com/example-org/cleaner/../../someone-else/cleaner/v1/c.tar.gz",
            "https://github.com/example-org/cleaner/%2e%2e/%2e%2e/someone-else/v1/c.tar.gz",
            "https://github.com/example-org/cleaner/./v1/c.tar.gz",
            "https://github.com/example-org\\cleaner/v1/c.tar.gz",
            "https://github.com/example-org/cleaner/v1/c d.tar.gz",
        ] {
            assert!(
                matches!(check_release_path(url), Err(PluginError::InvalidRequest(_))),
                "{url}"
            );
        }
        check_release_path(&format!(
            "{RELEASES}/v0.3.0/cleaner-0.3.0.tar.gz?download=1"
        ))
        .unwrap();
        check_release_path("https://example.test/cleaner.tar.gz").unwrap();
    }

    #[test]
    fn a_release_from_another_repository_through_dot_segments_asks_again() {
        let v3 = format!("{RELEASES}/v0.3.0/cleaner-0.3.0.tar.gz");
        let all: BTreeSet<Need> = Need::ALL.into();
        let (_, allowed) = grants(
            &plugin(&v3, "0.3.0", &["machine_storage"], Vec::new()),
            None,
            Some(&all),
        );
        let installed = plugin(&v3, "0.3.0", &["machine_storage"], allowed);
        let other = "https://github.com/example-org/cleaner/../../someone-else/cleaner/releases/download/v1/cleaner.tar.gz";
        let new = plugin(other, "0.4.0", &["machine_storage"], Vec::new());
        let (asks, kept) = grants(&new, Some(&installed), None);
        assert_eq!(asks, [Need::MachineStorage]);
        assert!(kept.is_empty());
    }

    #[test]
    fn an_install_asks_about_new_needs_only_and_grants_what_the_user_allows() {
        let all: BTreeSet<Need> = Need::ALL.into();
        let v3 = format!("{RELEASES}/v0.3.0/cleaner-0.3.0.tar.gz");
        let v4 = format!("{RELEASES}/v0.4.0/cleaner-0.4.0.tar.gz");

        // A new plugin asks about everything; refused, nothing is granted.
        let new = plugin(&v3, "0.3.0", &["machine_storage"], Vec::new());
        assert_eq!(grants(&new, None, None).0, [Need::MachineStorage]);
        assert!(grants(&new, None, Some(&BTreeSet::new())).1.is_empty());
        let (_, allowed) = grants(&new, None, Some(&all));
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].need, Need::MachineStorage);
        assert_eq!(allowed[0].origin, "https://github.com/example-org/cleaner");

        // An update from the same origin keeps the grant and asks nothing.
        let installed = plugin(&v3, "0.3.0", &["machine_storage"], allowed.clone());
        let update = plugin(&v4, "0.4.0", &["machine_storage"], Vec::new());
        assert_eq!(
            grants(&update, Some(&installed), None),
            (Vec::new(), allowed.clone())
        );

        // An update adding machine_storage asks about it.
        let without = plugin(&v3, "0.3.0", &[], Vec::new());
        assert_eq!(
            grants(&update, Some(&without), None).0,
            [Need::MachineStorage]
        );

        // A need refused before isn't asked again by an update that doesn't add it.
        let refused = plugin(&v3, "0.3.0", &["machine_storage"], Vec::new());
        assert!(grants(&update, Some(&refused), None).0.is_empty());

        // The same name from elsewhere keeps nothing and asks about everything.
        let elsewhere = plugin(
            "https://github.com/someone-else/cleaner/releases/download/v1/c.tar.gz",
            "0.5.0",
            &["machine_storage"],
            Vec::new(),
        );
        assert_eq!(
            grants(&elsewhere, Some(&installed), None),
            (vec![Need::MachineStorage], Vec::new())
        );
        assert!(!elsewhere.allowed(Need::MachineStorage));
        assert!(installed.allowed(Need::MachineStorage));
    }

    #[test]
    fn a_record_pt_cant_read_lists_its_plugin_as_unreadable_and_runs_nothing() {
        let plugins = tempfile::tempdir().unwrap();
        let folder = plugins.path().join("cleaner");
        let source = PluginSource::Folder {
            path: folder.clone(),
        };
        // A record without grants, as a build from before needs wrote.
        let record = serde_json::json!({ "source": source, "folder": folder });
        fs::write(plugins.path().join("cleaner.json"), record.to_string()).unwrap();
        fs::write(plugins.path().join("broken.json"), "{").unwrap();
        // A file whose name isn't a plugin's is no plugin's record.
        fs::write(plugins.path().join("Not A Plugin.json"), "{").unwrap();

        let mut loaded = load_records(plugins.path());
        loaded.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        let names: Vec<&str> = loaded.iter().map(|p| p.manifest.name.as_str()).collect();
        assert_eq!(names, ["broken", "cleaner"]);
        for plugin in &loaded {
            let error = plugin.unreadable.as_ref().expect("listed as unreadable");
            let record = plugins
                .path()
                .join(format!("{}.json", plugin.manifest.name));
            assert!(error.0.contains(&record.display().to_string()), "{error:?}");
            assert!(error.0.ends_with("install it again"), "{error:?}");
            assert!(plugin.manifest.actions.is_empty());
            assert!(plugin.grants.is_empty());
        }
        assert!(loaded[1].unreadable.as_ref().unwrap().0.contains("grants"));
    }

    #[test]
    fn a_record_with_no_grant_allows_no_need_and_a_new_record_keeps_its_answer() {
        let plugins = tempfile::tempdir().unwrap();
        let folder = plugins.path().join("cleaner");
        fs::create_dir_all(folder.join("page")).unwrap();
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::write(folder.join("page/index.html"), "").unwrap();
        fs::write(folder.join("settings.json"), "{}").unwrap();
        fs::write(folder.join("bin/run"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(folder.join("bin/run"), Permissions::from_mode(0o755)).unwrap();
        let manifest = serde_json::json!({
            "manifest_version": 1, "name": "cleaner", "title": "Cleaner", "version": "0.1.0",
            "description": "Invented.", "start": ["bin/run"], "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 }, "settings": "settings.json",
            "actions": [], "needs": ["machine_storage"]
        });
        fs::write(folder.join(manifest::MANIFEST_FILE), manifest.to_string()).unwrap();
        let source = PluginSource::Folder {
            path: folder.clone(),
        };
        let record = serde_json::json!({ "source": source, "folder": folder, "grants": [] });
        fs::write(plugins.path().join("cleaner.json"), record.to_string()).unwrap();

        let loaded = load_records(plugins.path());
        assert!(!loaded[0].allowed(Need::MachineStorage));

        let mut allowed = loaded[0].clone();
        let all: BTreeSet<Need> = Need::ALL.into();
        allowed.grants = grants(&allowed, None, Some(&all)).1;
        write_record(plugins.path(), &allowed).unwrap();
        assert!(load_records(plugins.path())[0].allowed(Need::MachineStorage));
    }
}
