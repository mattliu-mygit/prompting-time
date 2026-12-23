//! "Upload an archive…": the Mac sends a plugin's release archive to the cloud instance in parts
//! (`transfer`), and the cloud installs it from its own disk once it's whole, as an archive install,
//! so it goes through every check a release install does. Each request names the whole archive, so
//! the cloud keeps nothing but the parts, in its plugins' staging folder, which it empties when it
//! starts. An upload abandoned partway stays there until then, or until it has gone a day without
//! a part (`remove_abandoned_uploads`).

use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use prompting_time_core::plugins::{
    InstallOutcome, MAX_ARCHIVE_BYTES, PluginError, PluginHost, PluginSource as CorePluginSource,
    is_sha256_hex,
};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::transfer::{self, FileManifest, PART_SIZE, TransferError};
use crate::{CommandError, PluginInstall, PluginNeed, Request, Response};

/// How long an upload's parts stay without a new part: far longer than a connection cut off
/// partway takes to come back.
pub const ABANDONED_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// What starts the name of an upload's folder in the staging folder.
const UPLOAD_PREFIX: &str = "upload-";

/// Errors from these that mean the cloud may hold some of the parts already.
const LOST_CONNECTION: &[&str] = &["cloud-unreachable", "outcome-unknown", "cloud-restarting"];

/// "Upload an archive…" as the window asks the Mac's shell: the archive on this Mac and the SHA-256
/// Matt gave for it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UploadPluginRequest {
    pub path: String,
    pub sha256: String,
    /// The user's answer about the plugin's needs, as `InstallPluginRequest::access`.
    #[serde(default)]
    pub access: Option<Vec<PluginNeed>>,
    /// As `InstallPluginRequest::ask`.
    #[serde(default)]
    pub ask: bool,
}

/// The cloud's last step: install the uploaded archive `file`, with the user's answer about its
/// needs (`InstallPluginRequest::access`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstallPluginUploadRequest {
    #[serde(flatten)]
    pub file: FileManifest,
    #[serde(default)]
    pub access: Option<Vec<PluginNeed>>,
    /// As `InstallPluginRequest::ask`.
    #[serde(default)]
    pub ask: bool,
}

/// Part `index` of the archive `file`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WritePluginUploadPartRequest {
    pub file: FileManifest,
    pub index: u32,
    #[serde(with = "crate::dto::base64_bytes")]
    #[specta(type = String)]
    pub bytes: Vec<u8>,
}

/// The parts of an archive the cloud instance doesn't hold yet, by index.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
pub struct PluginUploadParts {
    pub missing: Vec<u32>,
}

fn error(code: &'static str, message: String, action: Option<&str>) -> CommandError {
    CommandError {
        code: code.into(),
        message,
        action: action.map(str::to_owned),
    }
}

fn io_error(what: &str, failure: io::Error) -> CommandError {
    error(
        "plugin-upload-error",
        format!("Prompting Time could not {what} the uploaded archive: {failure}."),
        None,
    )
}

fn damaged(what: String) -> CommandError {
    error(
        "damaged",
        format!("{what} arrived damaged, so nothing was installed."),
        Some("Upload it again."),
    )
}

fn too_large(size: u64) -> CommandError {
    let mib = |bytes: u64| bytes.div_ceil(1024 * 1024);
    error(
        "plugin-archive-too-large",
        format!(
            "The archive is {} MiB, and Prompting Time installs archives of at most {} MiB, the most it downloads for a release.",
            mib(size),
            mib(MAX_ARCHIVE_BYTES)
        ),
        None,
    )
}

/// Where the cloud keeps `file`'s parts, once what the Mac says of it holds: a bare name, a
/// SHA-256, no more than a release install downloads, and as many parts as its size takes.
fn folder(plugins: &PluginHost, file: &FileManifest) -> Result<PathBuf, CommandError> {
    if Path::new(&file.name).file_name() != Some(file.name.as_ref()) || !is_sha256_hex(&file.sha256)
    {
        return Err(error(
            "invalid-request",
            "The archive's name or SHA-256 is invalid.".to_owned(),
            None,
        ));
    }
    if file.size > MAX_ARCHIVE_BYTES {
        return Err(too_large(file.size));
    }
    if file.parts.len() as u64 != file.size.div_ceil(PART_SIZE) {
        return Err(error(
            "invalid-request",
            "The archive's parts don't add up to its size.".to_owned(),
            None,
        ));
    }
    Ok(plugins
        .staging_dir()
        .join(format!("{UPLOAD_PREFIX}{}", file.sha256)))
}

/// The cloud's first step: the parts of `file` it lacks.
pub(crate) fn receive(
    plugins: &PluginHost,
    file: &FileManifest,
) -> Result<PluginUploadParts, CommandError> {
    let folder = folder(plugins, file)?;
    fs::create_dir_all(&folder).map_err(|failure| io_error("keep", failure))?;
    let missing = transfer::missing_parts(&folder, file);
    Ok(PluginUploadParts {
        missing: missing.into_iter().map(|index| index as u32).collect(),
    })
}

/// Keeps a part of the archive, refused unless it's at most a part long and its SHA-256 is the
/// manifest's.
pub(crate) fn write_part(
    plugins: &PluginHost,
    request: &WritePluginUploadPartRequest,
) -> Result<(), CommandError> {
    let file = &request.file;
    let folder = folder(plugins, file)?;
    let part = || format!("Part {} of {}", u64::from(request.index) + 1, file.name);
    if request.bytes.len() as u64 > PART_SIZE {
        return Err(damaged(part()));
    }
    transfer::store_part(&folder, file, request.index as usize, &request.bytes).map_err(|failure| {
        match failure {
            TransferError::Io(failure) => io_error("keep", failure),
            _ => damaged(part()),
        }
    })
}

/// Joins the parts once the whole archive's SHA-256 is the manifest's and installs it as an
/// archive install; the parts are gone after, whether it installed, asked about the plugin's needs,
/// or failed, so an install with the user's answer uploads them again.
pub(crate) async fn install(
    plugins: &PluginHost,
    request: &InstallPluginUploadRequest,
    progress: &(dyn Fn(String) + Sync),
) -> Result<Response, CommandError> {
    let file = &request.file;
    // Taken whole by this install, so another of the same archive at once finds no parts.
    let uploaded = folder(plugins, file)?;
    let folder = uploaded.with_file_name(format!("install-{}", uuid::Uuid::new_v4()));
    fs::rename(&uploaded, &folder).map_err(|failure| io_error("join", failure))?;
    progress("Checking the archive".to_owned());
    let installed = match transfer::assemble(&folder, file) {
        Ok(path) => {
            progress("Installing the plugin".to_owned());
            let source = CorePluginSource::Archive {
                path,
                sha256: file.sha256.clone(),
            };
            plugins
                .install_asking(
                    source,
                    crate::conversions::access(request.access.as_deref(), request.ask),
                )
                .await
                .map_err(CommandError::from)
        }
        Err(TransferError::Io(failure)) => Err(io_error("join", failure)),
        Err(_) => Err(damaged(format!("The archive {}", file.name))),
    };
    let _ = fs::remove_dir_all(&folder);
    Ok(match installed? {
        InstallOutcome::Installed(snapshot) => Response::Plugin((*snapshot).into()),
        InstallOutcome::Asks(question) => Response::PluginAccessQuestion(question.into()),
    })
}

/// Removes the uploads in the staging folder that went `ABANDONED_AFTER` without a part, each of
/// which writes a file into its folder. An upload tried again after starts over.
pub fn remove_abandoned_uploads(plugins: &PluginHost) {
    let Ok(entries) = fs::read_dir(plugins.staging_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let upload = entry
            .file_name()
            .to_string_lossy()
            .starts_with(UPLOAD_PREFIX);
        let modified = entry.metadata().and_then(|metadata| metadata.modified());
        let abandoned = modified
            .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age >= ABANDONED_AFTER));
        if upload && abandoned {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The Mac's side: sends the archive at `path` on this Mac to the cloud instance through `cloud`,
/// in parts checked by their SHA-256, then installs it there, refusing an archive whose SHA-256
/// isn't `sha256` or that's over the size a release install downloads before sending any of it.
/// Only the parts the cloud lacks go, so an upload the connection cut off goes on where it stopped
/// when tried again. `progress` gets "Sent 2 of 5 parts" as they go, then the cloud's steps.
/// `access` is the user's answer about the plugin's needs, as an install's.
pub async fn upload_plugin<F, Fut>(
    path: &Path,
    sha256: &str,
    access: Option<Vec<PluginNeed>>,
    ask: bool,
    cloud: F,
    progress: &(dyn Fn(String) + Sync),
) -> Result<PluginInstall, CommandError>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    let read_error = |failure: io::Error| {
        error(
            "plugin-upload-error",
            format!(
                "Prompting Time could not read {}: {failure}.",
                path.display()
            ),
            None,
        )
    };
    let (Some(folder), Some(name)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
    ) else {
        return Err(read_error(io::ErrorKind::InvalidInput.into()));
    };
    let size = fs::metadata(path).map_err(read_error)?.len();
    if size > MAX_ARCHIVE_BYTES {
        return Err(too_large(size));
    }
    let file = transfer::describe(folder, name).map_err(read_error)?;
    let expected = sha256.trim().to_ascii_lowercase();
    if file.sha256 != expected {
        let actual = file.sha256;
        return Err(PluginError::ChecksumMismatch { expected, actual }.into());
    }
    let sent = async {
        let request = Request::ReceivePluginUpload(file.clone());
        let parts: PluginUploadParts = cloud(request).await.and_then(TryInto::try_into)?;
        let total = file.parts.len();
        let mut sent = total - parts.missing.len();
        progress(format!("Sent {sent} of {total} parts"));
        for index in parts.missing {
            let bytes = transfer::read_part(folder, name, index as usize)
                .map_err(|failure| read_error(io::Error::other(failure)))?;
            let request = WritePluginUploadPartRequest {
                file: file.clone(),
                index,
                bytes,
            };
            let request = Request::WritePluginUploadPart(Box::new(request));
            let () = cloud(request).await.and_then(TryInto::try_into)?;
            sent += 1;
            progress(format!("Sent {sent} of {total} parts"));
        }
        Ok::<_, CommandError>(())
    };
    sent.await.map_err(|mut failure| {
        if LOST_CONNECTION.contains(&failure.code.as_ref()) {
            failure.action = Some(
                "Upload it again once the cloud instance is back: the parts it holds aren't sent again."
                    .to_owned(),
            );
        }
        failure
    })?;
    cloud(Request::InstallPluginUpload(InstallPluginUploadRequest {
        file,
        access,
        ask,
    }))
    .await
    .and_then(TryInto::try_into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use prompting_time_core::plugins::PluginHostConfig;

    fn host(root: &Path) -> PluginHost {
        PluginHost::new(PluginHostConfig::new(
            root.join("plugins"),
            root.join("state"),
        ))
        .unwrap()
    }

    /// An invented archive of three parts, its manifest, and its parts.
    fn archive() -> (FileManifest, Vec<Vec<u8>>) {
        let bytes: Vec<u8> = (0..PART_SIZE * 2 + 9)
            .map(|byte| (byte % 251) as u8)
            .collect();
        let parts: Vec<Vec<u8>> = bytes
            .chunks(PART_SIZE as usize)
            .map(<[u8]>::to_vec)
            .collect();
        let file = FileManifest {
            name: "invented-0.1.0.tar.gz".to_owned(),
            size: bytes.len() as u64,
            sha256: transfer::sha256(&bytes),
            parts: parts.iter().map(|part| transfer::sha256(part)).collect(),
        };
        (file, parts)
    }

    fn write(
        plugins: &PluginHost,
        file: &FileManifest,
        index: u32,
        bytes: &[u8],
    ) -> Result<(), CommandError> {
        let request = WritePluginUploadPartRequest {
            file: file.clone(),
            index,
            bytes: bytes.to_vec(),
        };
        write_part(plugins, &request)
    }

    #[tokio::test]
    async fn a_damaged_part_or_a_whole_that_isnt_its_sha256_is_refused_and_nothing_installs() {
        let root = tempfile::tempdir().unwrap();
        let plugins = host(root.path());
        let (file, parts) = archive();
        assert_eq!(receive(&plugins, &file).unwrap().missing, [0, 1, 2]);

        let mut damaged = parts[1].clone();
        damaged[0] ^= 1;
        let refused = write(&plugins, &file, 1, &damaged).unwrap_err();
        assert_eq!(refused.code, "damaged");
        assert_eq!(
            refused.message,
            "Part 2 of invented-0.1.0.tar.gz arrived damaged, so nothing was installed."
        );
        write(&plugins, &file, 0, &parts[0]).unwrap();
        write(&plugins, &file, 2, &parts[2]).unwrap();
        assert_eq!(receive(&plugins, &file).unwrap().missing, [1]);

        // Parts that each match, under a whole-file SHA-256 they don't make.
        let lying = FileManifest {
            sha256: "0".repeat(64),
            ..file.clone()
        };
        receive(&plugins, &lying).unwrap();
        for (index, part) in parts.iter().enumerate() {
            write(&plugins, &lying, index as u32, part).unwrap();
        }
        let request = InstallPluginUploadRequest {
            file: lying.clone(),
            access: None,
            ask: false,
        };
        let refused = install(&plugins, &request, &|_| {}).await.unwrap_err();
        assert_eq!(refused.code, "damaged");
        assert!(
            refused
                .message
                .starts_with("The archive invented-0.1.0.tar.gz arrived damaged")
        );
        assert!(
            !plugins
                .staging_dir()
                .join(format!("upload-{}", lying.sha256))
                .exists()
        );
        assert!(plugins.list().await.is_empty());
    }

    #[test]
    fn of_two_installs_of_one_upload_at_once_one_gets_the_whole_archive() {
        let root = tempfile::tempdir().unwrap();
        let plugins = std::sync::Arc::new(host(root.path()));
        let (file, parts) = archive();
        for _ in 0..10 {
            receive(&plugins, &file).unwrap();
            for (index, part) in parts.iter().enumerate() {
                write(&plugins, &file, index as u32, part).unwrap();
            }
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let installs = (0..2).map(|_| {
                let (plugins, file, barrier) = (plugins.clone(), file.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    barrier.wait();
                    runtime
                        .block_on(install(
                            &plugins,
                            &InstallPluginUploadRequest {
                                file,
                                access: None,
                                ask: false,
                            },
                            &|_| {},
                        ))
                        .unwrap_err()
                })
            });
            let failed: Vec<CommandError> = installs
                .collect::<Vec<_>>()
                .into_iter()
                .map(|install| install.join().unwrap())
                .collect();
            // The invented archive is no plugin, so the install that took it fails unpacking it.
            let unpacked = |failure: &&CommandError| {
                failure.code == "plugin-archive-invalid"
                    && !failure.message.contains("No such file")
            };
            assert_eq!(failed.iter().filter(unpacked).count(), 1, "{failed:?}");
        }
    }

    #[test]
    fn a_parts_index_past_the_last_is_refused_saying_so() {
        let root = tempfile::tempdir().unwrap();
        let plugins = host(root.path());
        let (file, parts) = archive();
        receive(&plugins, &file).unwrap();
        let refused = write(&plugins, &file, u32::MAX, &parts[0]).unwrap_err();
        assert_eq!(refused.code, "damaged");
        assert_eq!(
            refused.message,
            "Part 4294967296 of invented-0.1.0.tar.gz arrived damaged, so nothing was installed."
        );
    }

    #[test]
    fn an_upload_a_day_without_a_part_is_removed_and_the_rest_of_the_staging_folder_stays() {
        let root = tempfile::tempdir().unwrap();
        let plugins = host(root.path());
        let (file, parts) = archive();
        let abandoned = FileManifest {
            sha256: "a".repeat(64),
            ..file.clone()
        };
        for upload in [&file, &abandoned] {
            receive(&plugins, upload).unwrap();
            write(&plugins, upload, 0, &parts[0]).unwrap();
        }
        let staging = plugins.staging_dir();
        let release = staging.join("release-download");
        fs::create_dir(&release).unwrap();
        let day_ago = std::time::SystemTime::now() - ABANDONED_AFTER;
        for folder in [
            staging.join(format!("upload-{}", abandoned.sha256)),
            release.clone(),
        ] {
            fs::File::open(folder)
                .unwrap()
                .set_modified(day_ago)
                .unwrap();
        }

        remove_abandoned_uploads(&plugins);

        let mut left: Vec<_> = fs::read_dir(&staging)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                release.file_name().unwrap().to_owned(),
                format!("upload-{}", file.sha256).into()
            ]
        );
        assert_eq!(receive(&plugins, &file).unwrap().missing, [1, 2]);
        assert_eq!(receive(&plugins, &abandoned).unwrap().missing, [0, 1, 2]);
    }

    #[test]
    fn an_archive_over_the_release_limit_a_bad_name_or_parts_that_dont_fit_its_size_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let plugins = host(root.path());
        let (file, _) = archive();
        let size = MAX_ARCHIVE_BYTES + 1;
        let oversized = FileManifest {
            size,
            parts: vec!["0".repeat(64); size.div_ceil(PART_SIZE) as usize],
            ..file.clone()
        };
        let refused = receive(&plugins, &oversized).unwrap_err();
        assert_eq!(refused.code, "plugin-archive-too-large");
        assert_eq!(
            refused.message,
            "The archive is 257 MiB, and Prompting Time installs archives of at most 256 MiB, the most it downloads for a release."
        );
        for bad in [
            FileManifest {
                name: "../escape.tar.gz".to_owned(),
                ..file.clone()
            },
            FileManifest {
                sha256: "../../x".to_owned(),
                ..file.clone()
            },
            FileManifest {
                size: 3,
                ..file.clone()
            },
        ] {
            assert_eq!(
                receive(&plugins, &bad).unwrap_err().code,
                "invalid-request",
                "{bad:?}"
            );
        }
        // A part longer than a part is refused, even when the manifest names its SHA-256.
        let long = vec![0; PART_SIZE as usize + 1];
        let lying = FileManifest {
            parts: vec![
                transfer::sha256(&long),
                file.parts[1].clone(),
                file.parts[2].clone(),
            ],
            ..file
        };
        receive(&plugins, &lying).unwrap();
        assert_eq!(
            write(&plugins, &lying, 0, &long).unwrap_err().code,
            "damaged"
        );
    }

    #[tokio::test]
    async fn the_mac_refuses_an_archive_over_the_limit_or_not_its_sha256_before_sending_any() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("invented-0.1.0.tar.gz");
        fs::write(&archive, b"invented archive").unwrap();
        let unreachable = async |request: Request| -> Result<Response, CommandError> {
            panic!("sent {request:?}")
        };
        let refused = upload_plugin(&archive, &"0".repeat(64), None, false, unreachable, &|_| {})
            .await
            .unwrap_err();
        assert_eq!(refused.code, "plugin-checksum-mismatch");

        fs::File::create(&archive)
            .unwrap()
            .set_len(MAX_ARCHIVE_BYTES + 1)
            .unwrap();
        let refused = upload_plugin(&archive, &"0".repeat(64), None, false, unreachable, &|_| {})
            .await
            .unwrap_err();
        assert_eq!(refused.code, "plugin-archive-too-large");
    }
}
