//! "Sync with cloud": the cloud instance exports its finished tasks as a backup, the Mac downloads
//! it in parts into `<app data>/backups/<date>/` (manifest.json and one `<task-id>.zst` per task,
//! read-only), and restores the tasks Matt picks as new local tasks.

use std::collections::HashSet;
use std::fs;
use std::future::Future;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use prompting_time_core::app::{AppError, PromptingTime};
use prompting_time_core::store::{BackupRows, RestoredOrigin, StoreError, StoredBackup};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta::Type;
use uuid::Uuid;

use crate::transfer::{self, FileManifest, TransferError};
use crate::{CommandError, Handler, Request, Response};

/// The backup format this Prompting Time writes, and the newest it reads. Bump it when a table a
/// backup carries changes in a way an older restore can't insert, and teach the restore to read
/// the older ones.
pub const BACKUP_FORMAT_VERSION: u32 = 1;
/// Where the cloud instance keeps its newest export until the Mac has downloaded it.
const EXPORTS_DIR: &str = "backup-exports";
const BACKUPS_DIR: &str = "backups";
/// Where a download in progress waits, under the backups folder, until every file has arrived.
const INCOMING_DIR: &str = ".incoming";
const MANIFEST_FILE: &str = "manifest.json";
/// How far before the last backup's `created_at` the next sync asks for changes, in milliseconds.
/// A write stamps `updated_at` with a `now` it may take before it waits for one of the store's
/// connections (up to sqlx's 30-second acquire timeout) and for SQLite's write lock (up to the
/// store's 5-second busy timeout), so a change committing after an export read its tasks can carry
/// a stamp up to about 35 seconds before the export's `created_at`. A task sent again that a backup
/// here already holds is dropped before it downloads.
const SINCE_MARGIN: i64 = 60_000;
/// The most a task's file decompresses to: past it the restore refuses the file as damaged, as the
/// SHA-256s cover only the compressed bytes and a few KiB of zstd can expand to many GiB. A chat's
/// rows are bounded each (an event's detail at 256 KiB), so this holds 2,000 of the largest events,
/// far past the chats seen so far, and keeps a restore's memory to a couple of GiB. Raise it if a
/// real chat's backup is refused for its size.
const TASK_CONTENT_LIMIT: u64 = 512 * 1024 * 1024;
/// The codes of a cloud call whose connection failed, which a resumed download tries again at the
/// next sync rather than starting over.
const LOST_CONNECTION: &[&str] = &["cloud-unreachable", "outcome-unknown"];
/// Words in the names of environment variables whose values a backup never carries.
const SECRET_NAMES: &[&str] = &[
    "TOKEN",
    "SECRET",
    "KEY",
    "PASSWORD",
    "CREDS",
    "CREDENTIAL",
    "AUTH",
];
/// The starts of the tokens Slack, Anthropic and GitHub issue; a backup never carries such a word.
const TOKEN_PREFIXES: &[&str] = &[
    "xoxa-",
    "xoxb-",
    "xoxe-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "xapp-",
    "sk-ant-",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "github_pat_",
];
const REDACTED: &str = "[redacted]";

/// A backup's list: its format, the cloud's ID for it, when the cloud made it (milliseconds by
/// its clock), and its tasks.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub format_version: u32,
    pub id: String,
    pub created_at: i64,
    pub tasks: Vec<BackupTask>,
}

/// A task in a backup: the cloud's task, its title and last change, the SHA-256 of its content
/// (which tells a restore whether it changed), and its file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BackupTask {
    pub conversation_id: String,
    pub title: String,
    pub updated_at: i64,
    pub content_hash: String,
    pub file: FileManifest,
}

/// A task's file, before zstd: the rows of its chat (`Store::export_conversation`).
#[derive(Deserialize, Serialize)]
struct TaskFile {
    rows: BackupRows,
}

/// The finished tasks changed after `since` (milliseconds by the cloud's clock), or all of them.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExportBackupRequest {
    pub since: Option<i64>,
}

/// Part `index` of a file in the cloud's export `backup_id`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReadBackupChunkRequest {
    pub backup_id: String,
    pub file: String,
    pub index: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
pub struct BackupChunk {
    #[serde(with = "crate::dto::base64_bytes")]
    #[specta(type = String)]
    pub bytes: Vec<u8>,
}

/// A backup stored on this Mac.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BackupSummary {
    pub id: String,
    /// When the cloud made it, in milliseconds since 1970.
    pub created_at: String,
    pub task_count: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadBackupRequest {
    pub backup_id: String,
}

/// An open backup: its tasks, each with whether this Mac has a copy of it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BackupContents {
    pub id: String,
    pub created_at: String,
    pub tasks: Vec<BackupTaskSummary>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BackupTaskSummary {
    /// The cloud's task.
    pub conversation_id: String,
    pub title: String,
    pub updated_at: String,
    pub copy: CopyState,
}

/// Whether this Mac has a copy, not archived, of a backup's task: none, one with the same content,
/// or only ones whose content changed since.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CopyState {
    None,
    Same,
    Changed,
}

/// What a restore does with a task whose copy here changed: add a second copy, or archive the
/// copies here and restore in their place.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum OnChanged {
    KeepBoth,
    Replace,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoreBackupRequest {
    pub backup_id: String,
    /// The cloud's tasks to restore.
    pub conversation_ids: Vec<String>,
    pub on_changed: OnChanged,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoreOutcome {
    pub tasks: Vec<RestoredTask>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoredTask {
    /// The cloud's task.
    pub conversation_id: String,
    pub title: String,
    pub result: RestoreResult,
    /// The new local task; None when it was skipped.
    pub local_id: Option<String>,
}

/// Restored as a new task; skipped, since a copy with the same content is here; or restored in
/// place of the copies here, which were archived.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RestoreResult {
    Restored,
    Skipped,
    Replaced,
}

fn error(code: &'static str, message: impl Into<String>, action: Option<&str>) -> CommandError {
    CommandError {
        code: code.into(),
        message: message.into(),
        action: action.map(str::to_owned),
    }
}

fn io_error(error: std::io::Error) -> CommandError {
    self::error(
        "backup-error",
        format!("Prompting Time could not read or write a backup: {error}."),
        None,
    )
}

fn damaged(what: impl std::fmt::Display) -> CommandError {
    error(
        "damaged",
        format!("{what}, so Prompting Time didn't keep it."),
        Some("Press Sync with cloud again to fetch it again."),
    )
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

/// The manifest in `bytes`, refused with "update Prompting Time" when its format is newer than
/// this Prompting Time reads.
fn read_manifest(bytes: &[u8]) -> Result<BackupManifest, CommandError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| damaged("The backup's manifest is damaged"))?;
    if let Some(version) = value["formatVersion"].as_u64()
        && version > u64::from(BACKUP_FORMAT_VERSION)
    {
        return Err(error(
            "update-required",
            format!("This backup was made by a newer Prompting Time (backup format {version})."),
            Some("Update Prompting Time to restore it."),
        ));
    }
    checked(serde_json::from_value(value).map_err(|_| damaged("The backup's manifest is damaged"))?)
}

/// `manifest`, once its ID is a UUID, as the cloud reads parts only of such an export, and each
/// task's file has the bare `<task-id>.zst` name the cloud gives it: the Mac joins the name onto
/// its backup folders, so another, such as `../x`, would reach outside.
fn checked(manifest: BackupManifest) -> Result<BackupManifest, CommandError> {
    if Uuid::parse_str(&manifest.id).is_ok()
        && manifest
            .tasks
            .iter()
            .all(|task| is_task_file(&task.file.name))
    {
        Ok(manifest)
    } else {
        Err(damaged("The backup's manifest is damaged"))
    }
}

/// Whether `name` is a task's file name in a backup: `<uuid>.zst`.
fn is_task_file(name: &str) -> bool {
    name.strip_suffix(".zst")
        .is_some_and(|stem| Uuid::parse_str(stem).is_ok())
}

/// The cloud's side of a sync: writes each finished task changed after `since` to a file of its
/// own in a new export, which replaces the one before, and returns the export's manifest.
pub(crate) async fn export(
    core: &PromptingTime,
    since: Option<i64>,
) -> Result<BackupManifest, CommandError> {
    // Taken before the tasks are read. A write stamped before it that commits after the read isn't
    // in this export; the Mac's next sync asks from SINCE_MARGIN earlier, so it's in that one.
    let created_at = now_millis();
    // A `since` ahead of this clock, such as one taken before the clock was set back, would hold
    // back every task until the clock passed it: everything is sent instead.
    let since = since.filter(|since| *since <= created_at);
    let id = Uuid::new_v4().to_string();
    let exports = core.data_dir().join(EXPORTS_DIR);
    // Only the newest export is kept: a download cut off resumes from it, and a new sync replaces
    // it. A second Mac syncing at once would cut the first one's off; it resumes by exporting anew.
    let _ = fs::remove_dir_all(&exports);
    let folder = exports.join(&id);
    fs::create_dir_all(&folder).map_err(io_error)?;
    let secrets = environment_secrets();
    let mut tasks = Vec::new();
    for overview in core.finished_conversations(since).await? {
        let conversation_id = overview.conversation.id;
        let mut rows = core
            .store()
            .export_conversation(conversation_id)
            .await
            .map_err(AppError::from)?;
        rows.values_mut()
            .flatten()
            .flat_map(|row| row.values_mut())
            .for_each(|value| redact(value, &secrets));
        let content = serde_json::to_vec(&TaskFile { rows }).expect("rows encode as JSON");
        let name = format!("{conversation_id}.zst");
        let compressed = zstd::encode_all(content.as_slice(), 3).map_err(io_error)?;
        fs::write(folder.join(&name), compressed).map_err(io_error)?;
        tasks.push(BackupTask {
            conversation_id: conversation_id.to_string(),
            title: overview.conversation.title,
            updated_at: overview.conversation.updated_at,
            content_hash: transfer::sha256(&content),
            file: transfer::describe(&folder, &name).map_err(io_error)?,
        });
    }
    Ok(BackupManifest {
        format_version: BACKUP_FORMAT_VERSION,
        id,
        created_at,
        tasks,
    })
}

/// The cloud's side of a download: one part of a file in its newest export.
pub(crate) fn read_chunk(
    core: &PromptingTime,
    request: &ReadBackupChunkRequest,
) -> Result<BackupChunk, CommandError> {
    let named = Uuid::parse_str(&request.backup_id).is_ok() && is_task_file(&request.file);
    if !named {
        return Err(error(
            "invalid-request",
            "The backup file's name is invalid.",
            None,
        ));
    }
    let folder = core.data_dir().join(EXPORTS_DIR).join(&request.backup_id);
    match transfer::read_part(&folder, &request.file, request.index as usize) {
        Ok(bytes) => Ok(BackupChunk { bytes }),
        Err(TransferError::Io(io)) if io.kind() == std::io::ErrorKind::NotFound => Err(error(
            "not-found",
            "The cloud instance no longer has that backup.",
            None,
        )),
        Err(other) => Err(error("not-found", other.to_string(), None)),
    }
}

/// The values of the environment variables whose names say they hold a secret, such as
/// PT_BEARER_TOKEN, SLACK_BOT_TOKEN or CLAUDE_CODE_OAUTH_TOKEN.
pub(crate) fn environment_secrets() -> Vec<String> {
    secrets_in(std::env::vars())
}

/// The values of `variables` whose names say they hold a secret and that look like one: one word
/// of at least 8 characters with something other than letters in it, as the tokens these names
/// hold have. Others, such as AUTH_MODE=production, would blank everyday words wherever they're
/// said; a secret of letters alone, such as a passphrase run together, is let through.
fn secrets_in(variables: impl Iterator<Item = (String, String)>) -> Vec<String> {
    variables
        .filter(|(name, value)| {
            let name = name.to_uppercase();
            value.len() >= 8
                && !value.contains(char::is_whitespace)
                && !value.chars().all(char::is_alphabetic)
                && SECRET_NAMES.iter().any(|word| name.contains(word))
        })
        .map(|(_, value)| value)
        .collect()
}

/// Blanks every secret in `value`'s strings, the password of every `scheme://user:password@host`
/// URL in them, such as a DATABASE_URL an agent printed, and every word starting like a known
/// token. Secrets are matched as they're spelled, so one said another way, such as percent- or
/// base64-encoded or split across lines, stays.
pub(crate) fn redact(value: &mut Value, secrets: &[String]) {
    let Value::String(text) = value else {
        return;
    };
    for secret in secrets {
        if text.contains(secret.as_str()) {
            *text = text.replace(secret.as_str(), REDACTED);
        }
    }
    let mut from = 0;
    while let Some(found) = text[from..].find("://") {
        let start = from + found + 3;
        let end = text[start..]
            .find(|character: char| character.is_whitespace() || "/?#\"'<>`".contains(character))
            .map_or(text.len(), |length| start + length);
        from = end;
        let authority = &text[start..end];
        if let Some(at) = authority.rfind('@')
            && let Some(colon) = authority[..at].find(':')
            && colon + 1 < at
        {
            text.replace_range(start + colon + 1..start + at, REDACTED);
            from = start + colon + 1 + REDACTED.len();
        }
    }
    let in_word = |character: char| character.is_ascii_alphanumeric() || "-_".contains(character);
    for prefix in TOKEN_PREFIXES {
        let mut from = 0;
        while let Some(found) = text[from..].find(prefix) {
            let start = from + found;
            // A prefix inside a word, such as `ghs_` in `highs_and_lows`, starts no token.
            if text[..start].chars().next_back().is_some_and(in_word) {
                from = start + prefix.len();
                continue;
            }
            let end = text[start..]
                .find(|character: char| !in_word(character))
                .map_or(text.len(), |length| start + length);
            text.replace_range(start..end, REDACTED);
            from = start + REDACTED.len();
        }
    }
}

/// The Mac's side of "Sync with cloud": asks `cloud` for the finished tasks changed since the
/// backup stored last, downloads each file in parts, and stores the backup under
/// `<app data>/backups/<date>/`. A sync cut off resumes at the next one, asking only for the parts
/// it lacks; one that can't resume from what it left, such as a damaged manifest, starts again
/// from a new export. None when no task finished since.
pub async fn sync_with_cloud<F, Fut>(
    local: &Handler,
    cloud: F,
) -> Result<Option<BackupSummary>, CommandError>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    // One sync at a time: a second would download into the same `.incoming`, and each would store
    // a folder holding the other's files. The lock is this process's; take a file lock instead if
    // another process ever syncs into the same data folder.
    let _syncing = local.syncing.try_lock().map_err(|_| {
        error(
            "sync-running",
            "A sync with the cloud is already running.",
            Some("Wait for it to finish."),
        )
    })?;
    let core = local.core()?;
    let backups = core.data_dir().join(BACKUPS_DIR);
    let incoming = backups.join(INCOMING_DIR);
    let mut resumed = incoming.join(MANIFEST_FILE).exists();
    loop {
        let manifest = if resumed {
            match fs::read(incoming.join(MANIFEST_FILE))
                .map_err(io_error)
                .and_then(|bytes| read_manifest(&bytes))
            {
                Ok(manifest) => manifest,
                Err(_) => {
                    resumed = false;
                    continue;
                }
            }
        } else {
            let since = core
                .store()
                .last_backup_created_at()
                .await
                .map_err(AppError::from)?
                .map(|since| since.saturating_sub(SINCE_MARGIN));
            let request = Request::ExportBackup(ExportBackupRequest { since });
            let manifest: BackupManifest = cloud(request).await?.try_into()?;
            if manifest.format_version > BACKUP_FORMAT_VERSION {
                return Err(error(
                    "update-required",
                    "The cloud instance runs a newer Prompting Time.",
                    Some("Update Prompting Time to sync with it."),
                ));
            }
            let mut manifest = checked(manifest)?;
            let held = held_tasks(&core, &backups, since).await?;
            manifest
                .tasks
                .retain(|task| !held.contains(&task.content_hash));
            let _ = fs::remove_dir_all(&incoming);
            if manifest.tasks.is_empty() {
                return Ok(None);
            }
            fs::create_dir_all(&incoming).map_err(io_error)?;
            let text = serde_json::to_vec_pretty(&manifest).expect("a manifest encodes as JSON");
            // Written whole or not at all, so a sync cut off here leaves no torn manifest.
            let partial = incoming.join(MANIFEST_FILE).with_extension("partial");
            fs::write(&partial, text).map_err(io_error)?;
            fs::rename(partial, incoming.join(MANIFEST_FILE)).map_err(io_error)?;
            manifest
        };
        match download(&incoming, &manifest, &cloud).await {
            // The cloud refuses the export, such as one it replaced since, or a part arrives
            // damaged again: start again from a new one, once.
            Err(Stopped::Cloud(error))
                if resumed && !LOST_CONNECTION.contains(&error.code.as_ref()) =>
            {
                resumed = false
            }
            // What the cut-off sync left can't make the backup, such as parts that join into a
            // file other than the manifest's: start again from a new export.
            Err(Stopped::Here(_)) if resumed => resumed = false,
            Err(Stopped::Cloud(error) | Stopped::Here(error)) => return Err(error),
            Ok(()) => return store(&core, &backups, &incoming, &manifest).await.map(Some),
        }
    }
}

/// The SHA-256 of each task's content, which names its ID too, in the backups here made after
/// `since`: the tasks a sync asking for changes since then may send again. A backup whose manifest
/// can't be read holds none.
async fn held_tasks(
    core: &PromptingTime,
    backups: &Path,
    since: Option<i64>,
) -> Result<HashSet<String>, CommandError> {
    let mut held = HashSet::new();
    let Some(since) = since else {
        return Ok(held);
    };
    for backup in core.store().backups().await.map_err(AppError::from)? {
        // Newest first.
        if backup.created_at <= since {
            break;
        }
        if let Ok(manifest) = fs::read(backups.join(&backup.folder).join(MANIFEST_FILE))
            .map_err(io_error)
            .and_then(|bytes| read_manifest(&bytes))
        {
            held.extend(manifest.tasks.into_iter().map(|task| task.content_hash));
        }
    }
    Ok(held)
}

/// Why a download stopped: the cloud's call failed or a part arrived damaged, which the next sync
/// tries again, or what's here can't make the backup.
enum Stopped {
    Cloud(CommandError),
    Here(CommandError),
}

async fn download<F, Fut>(
    folder: &Path,
    manifest: &BackupManifest,
    cloud: &F,
) -> Result<(), Stopped>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    for task in &manifest.tasks {
        if folder.join(&task.file.name).exists() {
            continue;
        }
        for index in transfer::missing_parts(folder, &task.file) {
            let request = Request::ReadBackupChunk(ReadBackupChunkRequest {
                backup_id: manifest.id.clone(),
                file: task.file.name.clone(),
                index: index as u32,
            });
            let chunk: BackupChunk = cloud(request)
                .await
                .and_then(TryInto::try_into)
                .map_err(Stopped::Cloud)?;
            transfer::store_part(folder, &task.file, index, &chunk.bytes).map_err(|_| {
                Stopped::Cloud(damaged(format!(
                    "Part {} of “{}” arrived damaged",
                    index + 1,
                    task.title
                )))
            })?;
        }
        transfer::assemble(folder, &task.file).map_err(|failure| {
            Stopped::Here(match failure {
                TransferError::Io(io) => io_error(io),
                _ => damaged(format!("“{}” arrived damaged", task.title)),
            })
        })?;
    }
    Ok(())
}

/// Moves the downloaded backup to its dated folder, makes its files read-only, and lists it; a
/// backup it can't list is removed.
async fn store(
    core: &PromptingTime,
    backups: &Path,
    incoming: &Path,
    manifest: &BackupManifest,
) -> Result<BackupSummary, CommandError> {
    let date = time::OffsetDateTime::from_unix_timestamp_nanos(
        i128::from(manifest.created_at) * 1_000_000,
    )
    .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let dated = format!(
        "{:04}-{:02}-{:02}-{:02}{:02}{:02}",
        date.year(),
        date.month() as u8,
        date.day(),
        date.hour(),
        date.minute(),
        date.second()
    );
    let folder = (1..)
        .map(|count| {
            if count == 1 {
                dated.clone()
            } else {
                format!("{dated}-{count}")
            }
        })
        .find(|name| !backups.join(name).exists())
        .expect("some name is free");
    for entry in fs::read_dir(incoming).map_err(io_error)? {
        let path = entry.map_err(io_error)?.path();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).map_err(io_error)?;
    }
    fs::rename(incoming, backups.join(&folder)).map_err(io_error)?;
    let backup = StoredBackup {
        id: manifest.id.clone(),
        folder,
        created_at: manifest.created_at,
        task_count: manifest.tasks.len() as i64,
    };
    if let Err(error) = core.store().record_backup(&backup).await {
        // Unlisted, the folder would be invisible, and the next sync would download it again.
        let _ = fs::remove_dir_all(backups.join(&backup.folder));
        return Err(AppError::from(error).into());
    }
    Ok(summary(&backup))
}

fn summary(backup: &StoredBackup) -> BackupSummary {
    BackupSummary {
        id: backup.id.clone(),
        created_at: backup.created_at.to_string(),
        task_count: backup.task_count as u32,
    }
}

pub(crate) async fn list(core: &PromptingTime) -> Result<Vec<BackupSummary>, CommandError> {
    let backups = core.store().backups().await.map_err(AppError::from)?;
    Ok(backups.iter().map(summary).collect())
}

/// The stored backup `backup_id`, its folder, and its manifest.
async fn open(
    core: &PromptingTime,
    backup_id: &str,
) -> Result<(StoredBackup, std::path::PathBuf, BackupManifest), CommandError> {
    let backup = core
        .store()
        .backups()
        .await
        .map_err(AppError::from)?
        .into_iter()
        .find(|backup| backup.id == backup_id)
        .ok_or_else(|| error("not-found", "That backup isn't on this Mac.", None))?;
    let folder = core.data_dir().join(BACKUPS_DIR).join(&backup.folder);
    let manifest = read_manifest(&fs::read(folder.join(MANIFEST_FILE)).map_err(io_error)?)?;
    Ok((backup, folder, manifest))
}

async fn copy_state(core: &PromptingTime, task: &BackupTask) -> Result<CopyState, CommandError> {
    let copies = core
        .store()
        .restored_copies(&task.conversation_id)
        .await
        .map_err(AppError::from)?;
    Ok(if copies.is_empty() {
        CopyState::None
    } else if copies
        .iter()
        .any(|copy| copy.content_hash == task.content_hash)
    {
        CopyState::Same
    } else {
        CopyState::Changed
    })
}

pub(crate) async fn load(
    core: &PromptingTime,
    backup_id: &str,
) -> Result<BackupContents, CommandError> {
    let (backup, _, manifest) = open(core, backup_id).await?;
    let mut tasks = Vec::new();
    for task in &manifest.tasks {
        tasks.push(BackupTaskSummary {
            conversation_id: task.conversation_id.clone(),
            title: task.title.clone(),
            updated_at: task.updated_at.to_string(),
            copy: copy_state(core, task).await?,
        });
    }
    Ok(BackupContents {
        id: backup.id,
        created_at: backup.created_at.to_string(),
        tasks,
    })
}

/// Restores the tasks `request` names as new local tasks: one with a copy of the same content here
/// is skipped, and one whose copy changed gets a second copy or replaces the copies here, as
/// `on_changed` says. The cloud's tasks are untouched.
pub(crate) async fn restore(
    core: &PromptingTime,
    request: RestoreBackupRequest,
) -> Result<RestoreOutcome, CommandError> {
    let (backup, folder, manifest) = open(core, &request.backup_id).await?;
    let picked = request
        .conversation_ids
        .iter()
        .map(|conversation_id| {
            let task = manifest
                .tasks
                .iter()
                .find(|task| &task.conversation_id == conversation_id);
            task.ok_or_else(|| error("invalid-request", "That task isn't in the backup.", None))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut tasks = Vec::new();
    for task in picked {
        let state = copy_state(core, task).await?;
        let replace = state == CopyState::Changed && request.on_changed == OnChanged::Replace;
        let local_id = if state == CopyState::Same {
            None
        } else {
            let rows = read_task(&folder, task)?;
            let replaced = if replace {
                core.store()
                    .restored_copies(&task.conversation_id)
                    .await
                    .map_err(AppError::from)?
            } else {
                Vec::new()
            };
            // A copy with a turn running can't be archived, so the restore stops before it makes
            // a new one.
            if let Some(copy) = replaced.iter().find(|copy| copy.running) {
                return Err(
                    AppError::from(StoreError::ConversationBusy(copy.conversation_id)).into(),
                );
            }
            let origin = RestoredOrigin {
                backup_id: backup.id.clone(),
                source_id: task.conversation_id.clone(),
                content_hash: task.content_hash.clone(),
            };
            let restored = match core.restore_copy(&rows, &origin).await {
                Err(AppError::ConversationPersistence {
                    source:
                        StoreError::InvalidData {
                            entity: "backup", ..
                        },
                    ..
                }) => return Err(damaged_task(task)),
                restored => restored?,
            };
            // Archived only once the new copy is made: a failure here leaves both, not neither.
            for copy in replaced {
                core.archive(copy.conversation_id).await?;
            }
            Some(restored.to_string())
        };
        tasks.push(RestoredTask {
            conversation_id: task.conversation_id.clone(),
            title: task.title.clone(),
            result: match (state, replace) {
                (CopyState::Same, _) => RestoreResult::Skipped,
                (_, true) => RestoreResult::Replaced,
                _ => RestoreResult::Restored,
            },
            local_id,
        });
    }
    Ok(RestoreOutcome { tasks })
}

fn damaged_task(task: &BackupTask) -> CommandError {
    error(
        "damaged",
        format!("The backup's copy of “{}” is damaged.", task.title),
        Some("Sync with cloud again and restore it from the new backup."),
    )
}

/// A task's rows, once its file and content match the manifest's SHA-256s.
fn read_task(folder: &Path, task: &BackupTask) -> Result<BackupRows, CommandError> {
    let compressed = fs::read(folder.join(&task.file.name)).map_err(io_error)?;
    if transfer::sha256(&compressed) != task.file.sha256 {
        return Err(damaged_task(task));
    }
    let content = decompress(&compressed, TASK_CONTENT_LIMIT).ok_or_else(|| damaged_task(task))?;
    if transfer::sha256(&content) != task.content_hash {
        return Err(damaged_task(task));
    }
    let file: TaskFile = serde_json::from_slice(&content).map_err(|_| damaged_task(task))?;
    Ok(file.rows)
}

/// `compressed` decompressed, or None when it isn't zstd or decompresses past `limit` bytes.
pub(crate) fn decompress(compressed: &[u8], limit: u64) -> Option<Vec<u8>> {
    let mut content = Vec::new();
    zstd::stream::read::Decoder::new(compressed)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut content)
        .ok()?;
    (content.len() as u64 <= limit).then_some(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_blanks_secret_values_and_token_words() {
        let mut value = Value::from(
            "token invented-secret-value, then xoxb-invented-123, xoxr-invented-4 and \
             sk-ant-invented_9. done",
        );
        redact(&mut value, &["invented-secret-value".to_owned()]);
        assert_eq!(
            value,
            Value::from("token [redacted], then [redacted], [redacted] and [redacted]. done")
        );
        let mut words = Value::from("plot the highs_and_lows, then call mask-ant-fix");
        redact(&mut words, &[]);
        assert_eq!(
            words,
            Value::from("plot the highs_and_lows, then call mask-ant-fix")
        );
    }

    #[test]
    fn a_url_password_is_blanked_whatever_its_variable_and_an_ordinary_url_is_kept() {
        let mut value = Value::from(
            "DATABASE_URL=postgres://app:invented-pass-1@db.example.test:5432/app and \
             redis://:invented-pass-2@cache.example.test, see https://docs.example.test/a@b \
             or https://someone@example.test/path?x=1",
        );
        redact(&mut value, &[]);
        assert_eq!(
            value,
            Value::from(
                "DATABASE_URL=postgres://app:[redacted]@db.example.test:5432/app and \
                 redis://:[redacted]@cache.example.test, see https://docs.example.test/a@b \
                 or https://someone@example.test/path?x=1"
            )
        );
    }

    #[test]
    fn only_secret_looking_values_of_secret_sounding_names_are_secrets() {
        let variables = [
            ("AUTH_MODE", "production"),
            ("PT_KEY_HINT", "see the vault entry"),
            ("PT_INVENTED_API_KEY", "invented-key-4711"),
            ("PT_INVENTED_TOKEN", "InventedLettersOnly"),
            ("PT_INVENTED_PASSWORD", "short-1"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(secrets_in(variables.into_iter()), ["invented-key-4711"]);
    }

    #[test]
    fn a_task_file_decompressing_past_the_limit_is_refused() {
        let content = vec![b'x'; 64 * 1024];
        let compressed = zstd::encode_all(content.as_slice(), 3).unwrap();
        let length = |limit| decompress(&compressed, limit).map(|content| content.len());
        assert_eq!(length(64 * 1024), Some(content.len()));
        assert_eq!(length(64 * 1024 - 1), None);
        assert!(decompress(b"not zstd", 64 * 1024).is_none());
    }

    #[test]
    fn a_newer_manifest_is_refused_with_update_prompting_time() {
        let error = read_manifest(br#"{"formatVersion": 2, "anything": "new"}"#).unwrap_err();
        assert_eq!(error.code, "update-required");
        assert_eq!(
            error.action.as_deref(),
            Some("Update Prompting Time to restore it.")
        );
    }

    #[test]
    fn a_manifest_without_a_format_version_is_damaged() {
        for manifest in [r#"{"id": "invented"}"#, r#"{"formatVersion": "1"}"#] {
            assert_eq!(
                read_manifest(manifest.as_bytes()).unwrap_err().code,
                "damaged"
            );
        }
    }
}
