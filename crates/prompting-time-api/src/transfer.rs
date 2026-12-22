//! Files sent between instances in parts, each checked by its SHA-256 as it arrives, so a
//! transfer cut off resumes by asking only for the parts it lacks. A part is a plain slice of the
//! file: the files sent are already compressed. Backups pull parts with `ReadBackupChunk`; a move
//! reads them with `ReadHandoffPart` and writes them with `WriteHandoffPart`.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 8 MiB: about 11 MB as base64 in one frame, within the Mac's 128 MiB frame limit.
pub const PART_SIZE: u64 = 8 * 1024 * 1024;

/// A file to send: its name in its folder, size, SHA-256, and each part's SHA-256 in order.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct FileManifest {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub parts: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("part {index} of {name} doesn't match its SHA-256")]
    DamagedPart { name: String, index: usize },
    #[error("{name} doesn't match its SHA-256")]
    DamagedFile { name: String },
    #[error("{name} has no part {index}")]
    NoSuchPart { name: String, index: usize },
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The manifest of `folder/name`.
pub fn describe(folder: &Path, name: &str) -> io::Result<FileManifest> {
    let bytes = fs::read(folder.join(name))?;
    Ok(FileManifest {
        name: name.to_owned(),
        size: bytes.len() as u64,
        sha256: sha256(&bytes),
        parts: bytes.chunks(PART_SIZE as usize).map(sha256).collect(),
    })
}

/// Part `index` of `folder/<file.name>`.
pub fn read_part(folder: &Path, file: &str, index: usize) -> Result<Vec<u8>, TransferError> {
    let mut opened = fs::File::open(folder.join(file))?;
    let start = index as u64 * PART_SIZE;
    if start >= opened.metadata()?.len() {
        return Err(TransferError::NoSuchPart {
            name: file.to_owned(),
            index,
        });
    }
    opened.seek(SeekFrom::Start(start))?;
    let mut part = Vec::new();
    opened.take(PART_SIZE).read_to_end(&mut part)?;
    Ok(part)
}

fn part_path(folder: &Path, file: &FileManifest, index: usize) -> PathBuf {
    folder.join(format!("{}.part{index}", file.name))
}

/// The parts of `file` that `folder` doesn't hold yet, checked, by index.
pub fn missing_parts(folder: &Path, file: &FileManifest) -> Vec<usize> {
    (0..file.parts.len())
        .filter(|&index| {
            fs::read(part_path(folder, file, index))
                .map_or(true, |bytes| sha256(&bytes) != file.parts[index])
        })
        .collect()
}

/// Keeps part `index` of `file` in `folder`, or refuses it when its SHA-256 isn't the manifest's.
pub fn store_part(
    folder: &Path,
    file: &FileManifest,
    index: usize,
    bytes: &[u8],
) -> Result<(), TransferError> {
    if file.parts.get(index) != Some(&sha256(bytes)) {
        return Err(TransferError::DamagedPart {
            name: file.name.clone(),
            index,
        });
    }
    let path = part_path(folder, file, index);
    let partial = path.with_extension("partial");
    fs::write(&partial, bytes)?;
    fs::rename(partial, path)?;
    Ok(())
}

/// Joins `file`'s parts in `folder` into `folder/<file.name>` once the whole file's SHA-256
/// matches, and removes the parts. The parts are written one at a time, so the size the manifest
/// claims allocates nothing.
pub fn assemble(folder: &Path, file: &FileManifest) -> Result<PathBuf, TransferError> {
    let path = folder.join(&file.name);
    let partial = path.with_extension("partial");
    let mut joined = fs::File::create(&partial)?;
    let (mut whole, mut size) = (Sha256::new(), 0);
    for index in 0..file.parts.len() {
        let part = fs::read(part_path(folder, file, index))?;
        whole.update(&part);
        size += part.len() as u64;
        joined.write_all(&part)?;
    }
    if size != file.size || format!("{:x}", whole.finalize()) != file.sha256 {
        let _ = fs::remove_file(&partial);
        return Err(TransferError::DamagedFile {
            name: file.name.clone(),
        });
    }
    fs::rename(partial, &path)?;
    for index in 0..file.parts.len() {
        fs::remove_file(part_path(folder, file, index))?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_comes_back_whole_from_its_parts_and_a_damaged_part_is_refused() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let bytes: Vec<u8> = (0..PART_SIZE * 2 + 5).map(|byte| byte as u8).collect();
        fs::write(source.path().join("task.zst"), &bytes).unwrap();
        let file = describe(source.path(), "task.zst").unwrap();
        assert_eq!(file.parts.len(), 3);
        assert_eq!(missing_parts(target.path(), &file), [0, 1, 2]);
        let mut damaged = read_part(source.path(), "task.zst", 1).unwrap();
        damaged[0] ^= 1;
        assert!(matches!(
            store_part(target.path(), &file, 1, &damaged),
            Err(TransferError::DamagedPart { index: 1, .. })
        ));
        for index in [0, 2] {
            let part = read_part(source.path(), "task.zst", index).unwrap();
            store_part(target.path(), &file, index, &part).unwrap();
        }
        assert_eq!(missing_parts(target.path(), &file), [1]);
        let part = read_part(source.path(), "task.zst", 1).unwrap();
        store_part(target.path(), &file, 1, &part).unwrap();
        assert_eq!(
            fs::read(assemble(target.path(), &file).unwrap()).unwrap(),
            bytes
        );
        assert!(matches!(
            read_part(source.path(), "task.zst", 3),
            Err(TransferError::NoSuchPart { index: 3, .. })
        ));
    }

    #[test]
    fn a_manifest_claiming_a_huge_file_is_refused_as_damaged() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("task.zst.part0"), b"invented").unwrap();
        let file = FileManifest {
            name: "task.zst".to_owned(),
            size: u64::MAX,
            sha256: sha256(b"invented"),
            parts: vec![sha256(b"invented")],
        };
        assert!(matches!(
            assemble(folder.path(), &file),
            Err(TransferError::DamagedFile { .. })
        ));
        assert!(!folder.path().join("task.zst").exists());
    }
}
