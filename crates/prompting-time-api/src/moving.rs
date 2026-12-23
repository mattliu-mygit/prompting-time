//! Moving a chat between the Mac and the cloud instance ("Move to cloud", "Move to Mac"). The
//! source exports a bundle under `<data>/handoffs/<id>/`: its manifest, the chat's rows with the
//! same IDs (`rows.json.zst`), its CLI's session in eevee's archive format (`session.tar.gz`), and
//! either its folder's files (`workspace.tar`), or, for a task on a repo, its work in a git bundle
//! (`repo.bundle`, `repo.rs`). The destination receives it in parts, checks them, and accepts it:
//! it places the session where its CLI resumes it, and makes the chat its own, the commit point.
//! The source then marks its copy moved. The Mac drives every move, in steps a repeat answers as
//! the first time, so a move cut off goes on at the next start or reconnect. Devin's chats don't
//! move: eevee can't pack one Devin session alone.
//!
//! A task on a repo lands on the cloud in a sandbox on its store, at `/workspace/head`, its work
//! in its carry folder, where its first turn puts it back over the checkout; and on the Mac in a
//! worktree Prompting Time owns of Matt's clone, on the chat's own branch. Earlier messages keep
//! the paths of where the task ran before.

mod repo;

use std::fs;
use std::future::Future;
use std::io;
use std::path::{Component, Path, PathBuf};

use eevee::archive::{RunsIn, pack_session, unpack_session};
use eevee::registry::Cli;
use prompting_time_core::app::{AppError, Arrival, PromptingTime};
use prompting_time_core::domain::{ConversationId, RemoteRepo};
use prompting_time_core::providers::eevee::TASK_FOLDER;
use prompting_time_core::providers::{ProviderId as CoreProviderId, provider_command};
use prompting_time_core::store::{
    BackupRows, HandoffRecord, HandoffRole, HandoffStep, Place, StoreError,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::backups::{decompress, redact_value, secrets};
use crate::transfer::{self, FileManifest, TransferError};
use crate::{
    BackupChunk, CommandError, ConversationSummary, Handler, LoadConversationRequest, ProviderId,
    Request, Response, parse_conversation_id,
};
pub use repo::MovedRepo;

/// The bundle format this Prompting Time writes, and the newest it reads. Format 2 added a task's
/// repo, and 3 counts the messages each provider session had seen, where 1 and 2 named the
/// sequence of the last of them, which the destination gives anew: their sessions arrive having
/// seen none, so the CLI misses none.
pub const HANDOFF_FORMAT_VERSION: u32 = 3;
const HANDOFFS_DIR: &str = "handoffs";
const MANIFEST_FILE: &str = "manifest.json";
const ROWS_FILE: &str = "rows.json.zst";
const WORKSPACE_FILE: &str = "workspace.tar";
const SESSION_FILE: &str = "session.tar.gz";
const REPO_FILE: &str = "repo.bundle";
/// The files a bundle may hold.
const FILES: [&str; 4] = [ROWS_FILE, WORKSPACE_FILE, SESSION_FILE, REPO_FILE];
/// What the cloud instance's carry folder of a task on a repo keeps of its work (`repo.rs` in the
/// core): the commit it started from, its branch, and its work since.
const CARRIED_HEAD: &str = "head";
const CARRIED_BRANCH: &str = "branch";
const CARRIED_BUNDLE: &str = "task.bundle";
/// The most a chat's rows decompress to, as a backup's task file may.
const ROWS_LIMIT: u64 = 512 * 1024 * 1024;
/// The most a chat's folder may hold to move, as a tar: eevee's limit for a session.
const WORKSPACE_LIMIT: u64 = 256 * 1024 * 1024;
/// How long a CLI's `--version` may take.
const VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// The codes of a call whose connection failed, or that the cloud didn't run as it replaces
/// itself: the move goes on at the next reconnect.
const LOST_CONNECTION: &[&str] = &["cloud-unreachable", "outcome-unknown", "cloud-restarting"];

/// Where this instance's CLIs keep the sessions a move carries.
#[derive(Clone, Debug)]
pub(crate) enum SessionPlace {
    /// Their own stores in this home, None for `$HOME` (Codex's in `CODEX_HOME`, else
    /// `~/.codex`): the Mac's.
    Home(Option<PathBuf>),
    /// The archives the cloud instance's sandboxes restore from (`Sandboxes::sessions`).
    Archives(PathBuf),
}

/// Which way a chat moves.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MoveDirection {
    ToCloud,
    ToMac,
}

impl MoveDirection {
    fn place(self) -> Place {
        match self {
            MoveDirection::ToCloud => Place::Cloud,
            MoveDirection::ToMac => Place::Mac,
        }
    }
}

/// A bundle: its format, the move and its chat, the chat's newest CLI with its session and
/// version, and its files.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HandoffManifest {
    pub format_version: u32,
    pub handoff_id: String,
    pub conversation_id: String,
    pub direction: MoveDirection,
    pub title: String,
    pub cli: Option<ProviderId>,
    pub native_session_id: Option<String>,
    pub cli_version: Option<String>,
    pub files: Vec<FileManifest>,
    /// A task on a repo's repo; its work is the file `repo.bundle`.
    #[serde(default)]
    pub repo: Option<MovedRepo>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExportHandoffRequest {
    pub handoff_id: String,
    pub conversation_id: String,
    pub direction: MoveDirection,
}

/// "Move to cloud" or "Move to Mac" for a chat, as the window asks the Mac's shell.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MoveConversationRequest {
    pub conversation_id: String,
    pub direction: MoveDirection,
    /// The Mac's clone a task on a repo moving to the Mac lands in, as Matt chose it; None to
    /// look among the folders of the Mac's chats.
    #[serde(default)]
    pub repo_folder: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRequest {
    pub handoff_id: String,
}

/// Part `index` of the bundle's file `file`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HandoffPart {
    pub handoff_id: String,
    pub file: String,
    pub index: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WriteHandoffPartRequest {
    pub handoff_id: String,
    pub file: String,
    pub index: u32,
    #[serde(with = "crate::dto::base64_bytes")]
    #[specta(type = String)]
    pub bytes: Vec<u8>,
}

/// The parts of a bundle the destination lacks.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
pub struct MissingParts {
    pub parts: Vec<HandoffPart>,
}

/// How far a move has come on one instance.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStatus {
    NotSeen,
    Exported,
    Receiving,
    Accepted,
    Finished,
    Aborted,
}

fn error(code: &'static str, message: impl Into<String>, action: Option<&str>) -> CommandError {
    CommandError {
        code: code.into(),
        message: message.into(),
        action: action.map(str::to_owned),
    }
}

fn io_error(error: io::Error) -> CommandError {
    self::error(
        "handoff-error",
        format!("Prompting Time could not read or write a move's files: {error}."),
        None,
    )
}

fn damaged(what: &str) -> CommandError {
    error(
        "damaged",
        format!("{what} arrived damaged, so the chat didn't move."),
        Some("Move it again."),
    )
}

fn not_found() -> CommandError {
    error(
        "not-found",
        "This instance has no record of that move.",
        None,
    )
}

fn ended(step: HandoffStep) -> CommandError {
    let how = match step {
        HandoffStep::Aborted => "was called off",
        _ => "has ended",
    };
    error("handoff-ended", format!("That move {how}."), None)
}

fn store(error: StoreError) -> CommandError {
    AppError::from(error).into()
}

fn folder(core: &PromptingTime, handoff_id: &str) -> Result<PathBuf, CommandError> {
    Uuid::parse_str(handoff_id)
        .map_err(|_| error("invalid-request", "The move's identifier is invalid.", None))?;
    Ok(core.data_dir().join(HANDOFFS_DIR).join(handoff_id))
}

fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = path.with_extension("partial");
    fs::write(&partial, bytes)?;
    fs::rename(partial, path)
}

pub(crate) fn cli(provider: CoreProviderId) -> Result<Cli, CommandError> {
    match provider {
        CoreProviderId::Claude => Ok(Cli::Claude),
        CoreProviderId::Codex => Ok(Cli::Codex),
        CoreProviderId::Devin => Err(AppError::from(StoreError::MoveRefused(
            prompting_time_core::store::MoveRefusal::Devin,
        ))
        .into()),
    }
}

fn eevee_error(error: eevee::error::Error) -> CommandError {
    self::error(
        "handoff-session",
        format!("The chat's agent session can't move: {}.", error.message),
        None,
    )
}

impl SessionPlace {
    /// The CLI's home in this place's stores.
    fn home(&self, cli: Cli) -> PathBuf {
        let given = match self {
            SessionPlace::Home(home) => home.clone(),
            SessionPlace::Archives(_) => None,
        };
        let home = given.clone().unwrap_or_else(|| {
            std::env::var_os("HOME").map_or_else(std::env::temp_dir, PathBuf::from)
        });
        match cli {
            Cli::Codex => match (given, std::env::var_os("CODEX_HOME")) {
                (None, Some(codex)) => PathBuf::from(codex),
                _ => home.join(".codex"),
            },
            _ => home,
        }
    }

    /// What the cloud keeps a sandboxed chat's session as: Claude's named after it, Codex's after
    /// the chat; its archive is `<name>.tar.gz`, and a task on a repo's carry folder `<name>`.
    fn kept_as(cli: Cli, native: &str, conversation: &str) -> String {
        match cli {
            Cli::Codex => format!("codex-{conversation}"),
            _ => native.to_owned(),
        }
    }

    /// The archive of a sandboxed chat's session.
    fn archive(sessions: &Path, cli: Cli, native: &str, conversation: &str) -> PathBuf {
        sessions.join(format!(
            "{}.tar.gz",
            Self::kept_as(cli, native, conversation)
        ))
    }

    /// Writes the session `native` of the chat `conversation` to `save` in eevee's archive format.
    /// The Mac packs it for the cloud's sandbox, which starts the chat in `start_in`, a task on a
    /// repo's checkout, or for a chat with no repo, in eevee's own folder.
    pub(crate) fn pack(
        &self,
        cli: Cli,
        native: &str,
        conversation: &str,
        save: &Path,
        start_in: Option<&Path>,
    ) -> Result<(), CommandError> {
        match self {
            SessionPlace::Archives(sessions) => {
                let archive = Self::archive(sessions, cli, native, conversation);
                fs::copy(&archive, save).map(|_| ()).map_err(|_| {
                    error(
                        "handoff-session",
                        "The chat's agent session isn't saved here, so it can't move.",
                        None,
                    )
                })
            }
            SessionPlace::Home(_) => {
                let runs_in = RunsIn::Provider { start_in };
                pack_session(cli, &self.home(cli), native, save, runs_in)
                    .map(|_| ())
                    .map_err(eevee_error)
            }
        }
    }

    /// Places the session `native` of the chat `conversation` from the archive `archive` where
    /// this place's CLI resumes it, the chat running in `workdir`: the cloud keeps the archive as
    /// the Mac packed it, and the Mac unpacks it, eevee moving Claude's to the project folder
    /// named after `workdir`, as Claude looks there.
    pub(crate) fn place(
        &self,
        cli: Cli,
        native: &str,
        conversation: &str,
        archive: &Path,
        workdir: &Path,
    ) -> Result<(), CommandError> {
        match self {
            SessionPlace::Archives(sessions) => {
                fs::create_dir_all(sessions).map_err(io_error)?;
                let target = Self::archive(sessions, cli, native, conversation);
                fs::copy(archive, target.with_extension("partial")).map_err(io_error)?;
                fs::rename(target.with_extension("partial"), target).map_err(io_error)
            }
            SessionPlace::Home(_) => {
                let home = self.home(cli);
                fs::create_dir_all(&home).map_err(io_error)?;
                unpack_session(cli, archive, &home, native, RunsIn::Local(workdir))
                    .map(|_| ())
                    .map_err(eevee_error)
            }
        }
    }

    /// Writes the work of the task on a repo in `workspace` to `save`, its session kept as `kept`
    /// on the cloud: the Mac bundles its folder's (`repo::pack`); the cloud copies the bundle its
    /// carry folder holds, which the release of its session saved last.
    fn pack_repo(
        &self,
        workspace: &prompting_time_core::domain::Workspace,
        kept: &str,
        save: &Path,
    ) -> Result<MovedRepo, CommandError> {
        let (SessionPlace::Archives(sessions), Some(remote)) = (self, &workspace.remote) else {
            return repo::pack(&workspace.execution_path, save);
        };
        let carry = sessions.join(kept);
        let read =
            |name: &str| fs::read_to_string(carry.join(name)).map(|text| text.trim().to_owned());
        let carried = (read(CARRIED_HEAD), read(CARRIED_BRANCH));
        let (Ok(start), Ok(branch)) = carried else {
            return Err(error(
                "move-refused",
                format!(
                    "The task's work on {} isn't saved on the cloud yet, so it can't move.",
                    remote.repository
                ),
                None,
            ));
        };
        fs::copy(carry.join(CARRIED_BUNDLE), save).map_err(io_error)?;
        Ok(MovedRepo {
            repository: remote.repository.clone(),
            branch: (!branch.is_empty()).then_some(branch),
            start,
        })
    }

    /// Puts the work of the task on `repo` in `bundle` where it goes on here, its session kept as
    /// `kept` on the cloud: the cloud writes it to the task's carry folder, where its sandbox's
    /// first turn puts it over the store's checkout; the Mac over `workdir`, the task's worktree.
    fn place_repo(
        &self,
        kept: &str,
        repo: &MovedRepo,
        bundle: &Path,
        workdir: &Path,
    ) -> io::Result<()> {
        let SessionPlace::Archives(sessions) = self else {
            return repo::unpack(bundle, workdir);
        };
        let carry = sessions.join(kept);
        let _ = fs::remove_dir_all(&carry);
        fs::create_dir_all(&carry)?;
        fs::write(carry.join(CARRIED_HEAD), &repo.start)?;
        fs::write(
            carry.join(CARRIED_BRANCH),
            repo.branch.as_deref().unwrap_or_default(),
        )?;
        fs::copy(bundle, carry.join(CARRIED_BUNDLE)).map(|_| ())
    }
}

/// The files and folders in `folder` as a tar, refusing a link or anything but a file or a folder.
fn pack_workspace(folder: &Path, save: &Path) -> Result<(), CommandError> {
    fn add(
        builder: &mut tar::Builder<fs::File>,
        root: &Path,
        relative: &Path,
        size: &mut u64,
    ) -> Result<(), CommandError> {
        let mut names: Vec<_> = fs::read_dir(root.join(relative))
            .map_err(io_error)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<_, _>>()
            .map_err(io_error)?;
        names.sort();
        for name in names {
            let path = relative.join(name);
            let full = root.join(&path);
            let meta = fs::symlink_metadata(&full).map_err(io_error)?;
            *size += meta.len() + 512;
            if *size > WORKSPACE_LIMIT {
                return Err(error(
                    "move-refused",
                    "The chat's folder holds over 256 MiB, too much to move.",
                    None,
                ));
            }
            if meta.is_dir() {
                builder.append_dir(&path, &full).map_err(io_error)?;
                add(builder, root, &path, size)?;
            } else if meta.is_file() {
                builder
                    .append_path_with_name(&full, &path)
                    .map_err(io_error)?;
            } else {
                return Err(error(
                    "move-refused",
                    format!(
                        "The chat's folder holds {}, which is a link or not a plain file, so it can't move.",
                        path.display()
                    ),
                    None,
                ));
            }
        }
        Ok(())
    }
    let mut builder = tar::Builder::new(fs::File::create(save).map_err(io_error)?);
    builder.follow_symlinks(false);
    add(&mut builder, folder, Path::new(""), &mut 0)?;
    builder
        .into_inner()
        .and_then(|file| file.sync_all())
        .map_err(io_error)
}

/// Unpacks the tar `archive` of plain files and folders into `folder`, refusing anything else and
/// any path leaving it before unpacking any. Each folder gets its mode once its files are in, so a
/// read-only one, as Go's module cache keeps, unpacks too.
fn unpack_workspace(archive: &Path, folder: &Path) -> io::Result<()> {
    let mut tar = tar::Archive::new(fs::File::open(archive)?);
    for entry in tar.entries()? {
        let entry = entry?;
        let path = entry.path()?.into_owned();
        let plain = matches!(
            entry.header().entry_type(),
            tar::EntryType::Regular | tar::EntryType::Directory
        );
        let inside = path
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        if !plain || !inside {
            return Err(io::Error::other(format!(
                "{} isn't a plain file or folder inside the chat's folder",
                path.display()
            )));
        }
    }
    tar::Archive::new(fs::File::open(archive)?).unpack(folder)
}

/// The manifest in `bytes`, refused with "update Prompting Time" when its format is newer, and as
/// damaged unless its IDs are UUIDs and its files the bundle's.
fn read_manifest(bytes: &[u8]) -> Result<HandoffManifest, CommandError> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| damaged("The move's manifest"))?;
    if let Some(version) = value["formatVersion"].as_u64()
        && version > u64::from(HANDOFF_FORMAT_VERSION)
    {
        return Err(error(
            "update-required",
            format!("This move was made by a newer Prompting Time (format {version})."),
            Some("Update Prompting Time on both, then move the chat again."),
        ));
    }
    let manifest: HandoffManifest =
        serde_json::from_value(value).map_err(|_| damaged("The move's manifest"))?;
    let named = |name: &str| FILES.contains(&name);
    let has = |name: &str| manifest.files.iter().any(|file| file.name == name);
    let mut names: Vec<_> = manifest.files.iter().map(|file| &file.name).collect();
    names.sort();
    names.dedup();
    let valid = Uuid::parse_str(&manifest.handoff_id).is_ok()
        && Uuid::parse_str(&manifest.conversation_id).is_ok()
        && names.len() == manifest.files.len()
        && manifest.files.iter().all(|file| named(&file.name))
        && has(ROWS_FILE)
        && has(SESSION_FILE) == manifest.native_session_id.is_some()
        && has(REPO_FILE) == manifest.repo.is_some()
        && (manifest.repo.as_ref()).is_none_or(|repo| {
            repo.valid() && manifest.cli.is_some() && manifest.native_session_id.is_some()
        });
    match valid {
        true => Ok(manifest),
        false => Err(damaged("The move's manifest")),
    }
}

/// `rows`, a chat a bundle of format `version` moved, as format `HANDOFF_FORMAT_VERSION` holds
/// them: before 3, a session's seen messages were the source's sequence, which can't be counted
/// here, so it has seen none.
fn upgrade(rows: &mut BackupRows, version: u32) {
    if version < 3 {
        for session in rows.get_mut("provider_sessions").into_iter().flatten() {
            session.insert("context_through_sequence".into(), 0.into());
        }
    }
}

fn manifest_bytes(manifest: &HandoffManifest) -> Vec<u8> {
    serde_json::to_vec_pretty(manifest).expect("a manifest encodes as JSON")
}

/// The move `handoff_id` here, if this instance has it in `role`.
async fn record(
    core: &PromptingTime,
    handoff_id: &str,
    role: HandoffRole,
) -> Result<Option<HandoffRecord>, CommandError> {
    let record = core.store().handoff(handoff_id).await.map_err(store)?;
    match record {
        Some(record) if record.role != role => Err(error(
            "invalid-request",
            "That move goes the other way on this instance.",
            None,
        )),
        record => Ok(record),
    }
}

/// The version of `provider`'s CLI this instance's chats run on: the number its `--version`
/// prints. On the cloud instance its sandboxes are made from its own image, so it's theirs too.
pub(crate) async fn cli_version(handler: &Handler, provider: CoreProviderId) -> Option<String> {
    let name = cli(provider).ok()?.binary();
    let binary =
        (handler.cli_dir.as_ref()).map_or_else(|| PathBuf::from(name), |dir| dir.join(name));
    let mut command = provider_command(binary);
    command.arg("--version").kill_on_drop(true);
    let output = tokio::time::timeout(VERSION_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    let printed = String::from_utf8_lossy(&output.stdout);
    (printed.split_whitespace())
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.contains('.') && word.starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_owned)
}

/// The source's export: marks the chat moving and builds its bundle, or, for a move it already
/// exported, the same bundle's manifest. A bundle it can't build calls the move off.
pub(crate) async fn export(
    handler: &Handler,
    request: ExportHandoffRequest,
) -> Result<HandoffManifest, CommandError> {
    let core = handler.core()?;
    let conversation_id = parse_conversation_id(&request.conversation_id)?;
    let folder = folder(&core, &request.handoff_id)?;
    let to = request.direction.place();
    let source = match record(&core, &request.handoff_id, HandoffRole::Source).await? {
        None => {
            core.begin_move(&request.handoff_id, conversation_id, to)
                .await?
        }
        Some(record) if record.conversation_id != conversation_id => {
            return Err(error(
                "invalid-request",
                "That move is another chat's.",
                None,
            ));
        }
        Some(record) if record.step != HandoffStep::Exported => return Err(ended(record.step)),
        Some(record) => {
            if let Some(sha256) = &record.bundle_sha256
                && let Ok(bytes) = fs::read(folder.join(MANIFEST_FILE))
                && &transfer::sha256(&bytes) == sha256
            {
                return read_manifest(&bytes);
            }
            core.store()
                .move_source(conversation_id)
                .await
                .map_err(store)?
        }
    };
    let built = build(handler, &core, &request, &source, &folder).await;
    if built.is_err() {
        let _ = core
            .store()
            .step_handoff(
                &request.handoff_id,
                HandoffStep::Exported,
                HandoffStep::Aborted,
            )
            .await;
        let _ = fs::remove_dir_all(&folder);
    }
    built
}

async fn build(
    handler: &Handler,
    core: &PromptingTime,
    request: &ExportHandoffRequest,
    source: &prompting_time_core::store::MoveSource,
    folder: &Path,
) -> Result<HandoffManifest, CommandError> {
    let conversation_id = parse_conversation_id(&request.conversation_id)?;
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder).map_err(io_error)?;
    let workspace = &source.workspace;
    let on_repo = workspace.project_root.is_some() || workspace.remote.is_some();
    let mut names = vec![ROWS_FILE];
    let mut repo = None;
    if let (Some(provider), Some(native)) = (source.provider, &source.native_session_id) {
        let cli = cli(provider)?;
        // Stopped first, so a cloud task's last save brings its work back.
        core.release_session(provider, native).await;
        if on_repo {
            let kept = SessionPlace::kept_as(cli, native, &request.conversation_id);
            let save = folder.join(REPO_FILE);
            repo = Some(handler.sessions.pack_repo(workspace, &kept, &save)?);
            names.push(REPO_FILE);
        }
        handler.sessions.pack(
            cli,
            native,
            &request.conversation_id,
            &folder.join(SESSION_FILE),
            on_repo.then_some(Path::new(TASK_FOLDER)),
        )?;
        names.push(SESSION_FILE);
    }
    if !on_repo {
        pack_workspace(&workspace.execution_path, &folder.join(WORKSPACE_FILE))?;
        names.push(WORKSPACE_FILE);
    }
    let secrets = secrets();
    let mut rows = core
        .store()
        .export_move(conversation_id, source.provider)
        .await
        .map_err(store)?;
    rows.values_mut()
        .flatten()
        .flat_map(|row| row.values_mut())
        .for_each(|value| redact_value(value, &secrets));
    let content = serde_json::to_vec(&rows).expect("rows encode as JSON");
    let compressed = zstd::encode_all(content.as_slice(), 3).map_err(io_error)?;
    fs::write(folder.join(ROWS_FILE), compressed).map_err(io_error)?;
    let title = (rows["conversations"].first())
        .and_then(|root| root.get("title")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    let manifest = HandoffManifest {
        format_version: HANDOFF_FORMAT_VERSION,
        handoff_id: request.handoff_id.clone(),
        conversation_id: request.conversation_id.clone(),
        direction: request.direction,
        title,
        cli: source.provider.map(Into::into),
        native_session_id: source.native_session_id.clone(),
        cli_version: match source.provider {
            Some(provider) => cli_version(handler, provider).await,
            None => None,
        },
        files: (names.iter())
            .map(|name| transfer::describe(folder, name))
            .collect::<Result<_, _>>()
            .map_err(io_error)?,
        repo,
    };
    let bytes = manifest_bytes(&manifest);
    write_whole(&folder.join(MANIFEST_FILE), &bytes).map_err(io_error)?;
    core.store()
        .set_handoff_bundle(&request.handoff_id, &transfer::sha256(&bytes))
        .await
        .map_err(store)?;
    Ok(manifest)
}

/// The destination's first step: records the move with its manifest, and says which parts of
/// its files it lacks; none once accepted.
pub(crate) async fn receive(
    handler: &Handler,
    manifest: HandoffManifest,
) -> Result<MissingParts, CommandError> {
    let core = handler.core()?;
    let manifest = read_manifest(&manifest_bytes(&manifest))?;
    let folder = folder(&core, &manifest.handoff_id)?;
    let conversation_id = parse_conversation_id(&manifest.conversation_id)?;
    let bytes = manifest_bytes(&manifest);
    let sha256 = transfer::sha256(&bytes);
    match record(&core, &manifest.handoff_id, HandoffRole::Destination).await? {
        None => {
            fs::create_dir_all(&folder).map_err(io_error)?;
            write_whole(&folder.join(MANIFEST_FILE), &bytes).map_err(io_error)?;
            core.store()
                .receive_move(&manifest.handoff_id, conversation_id, &sha256)
                .await
                .map_err(store)?;
        }
        Some(record) if record.bundle_sha256.as_deref() != Some(&sha256) => {
            return Err(error(
                "invalid-request",
                "That move's bundle changed since it was first sent.",
                None,
            ));
        }
        Some(record) if record.step == HandoffStep::Accepted => {
            return Ok(MissingParts { parts: Vec::new() });
        }
        Some(record) if record.step != HandoffStep::Receiving => return Err(ended(record.step)),
        Some(_) => {}
    }
    let parts = (manifest.files.iter())
        .filter(|file| {
            fs::read(folder.join(&file.name))
                .map_or(true, |bytes| transfer::sha256(&bytes) != file.sha256)
        })
        .flat_map(|file| {
            transfer::missing_parts(&folder, file)
                .into_iter()
                .map(|index| HandoffPart {
                    handoff_id: manifest.handoff_id.clone(),
                    file: file.name.clone(),
                    index: index as u32,
                })
        })
        .collect();
    Ok(MissingParts { parts })
}

/// The destination's folder and manifest of the move `handoff_id`, while it receives it.
async fn receiving(
    core: &PromptingTime,
    handoff_id: &str,
) -> Result<(PathBuf, HandoffManifest), CommandError> {
    let folder = folder(core, handoff_id)?;
    let manifest = read_manifest(&fs::read(folder.join(MANIFEST_FILE)).map_err(io_error)?)?;
    Ok((folder, manifest))
}

/// The source's part of a file of its bundle.
pub(crate) async fn read_part(
    handler: &Handler,
    request: HandoffPart,
) -> Result<BackupChunk, CommandError> {
    let core = handler.core()?;
    let record = record(&core, &request.handoff_id, HandoffRole::Source)
        .await?
        .ok_or_else(not_found)?;
    if record.step != HandoffStep::Exported {
        return Err(ended(record.step));
    }
    if !FILES.contains(&request.file.as_str()) {
        return Err(error(
            "invalid-request",
            "The bundle's file name is invalid.",
            None,
        ));
    }
    let folder = folder(&core, &request.handoff_id)?;
    match transfer::read_part(&folder, &request.file, request.index as usize) {
        Ok(bytes) => Ok(BackupChunk { bytes }),
        Err(other) => Err(error("not-found", other.to_string(), None)),
    }
}

/// The destination keeps a part of a file of the bundle, checked against its manifest.
pub(crate) async fn write_part(
    handler: &Handler,
    request: WriteHandoffPartRequest,
) -> Result<(), CommandError> {
    let core = handler.core()?;
    let record = record(&core, &request.handoff_id, HandoffRole::Destination)
        .await?
        .ok_or_else(not_found)?;
    if record.step != HandoffStep::Receiving {
        return Err(ended(record.step));
    }
    let (folder, manifest) = receiving(&core, &request.handoff_id).await?;
    let file = (manifest.files.iter())
        .find(|file| file.name == request.file)
        .ok_or_else(|| error("invalid-request", "The bundle has no such file.", None))?;
    transfer::store_part(&folder, file, request.index as usize, &request.bytes).map_err(|failure| {
        match failure {
            TransferError::Io(io) => io_error(io),
            _ => damaged(&format!("Part {} of {}", request.index + 1, file.name)),
        }
    })
}

/// The destination's commit: once every file is whole and its CLI's version is the source's,
/// places the session, fills the chat's folder, and makes the chat its own with the same IDs. A
/// repeat answers with the chat.
pub(crate) async fn accept(
    handler: &Handler,
    handoff_id: &str,
) -> Result<ConversationSummary, CommandError> {
    let core = handler.core()?;
    let record = record(&core, handoff_id, HandoffRole::Destination)
        .await?
        .ok_or_else(not_found)?;
    let conversation_id = record.conversation_id;
    match record.step {
        HandoffStep::Accepted => return summary(&core, conversation_id).await,
        HandoffStep::Receiving => {}
        step => return Err(ended(step)),
    }
    let (folder, manifest) = receiving(&core, handoff_id).await?;
    for file in &manifest.files {
        let whole = fs::read(folder.join(&file.name))
            .is_ok_and(|bytes| transfer::sha256(&bytes) == file.sha256);
        if !whole {
            transfer::assemble(&folder, file).map_err(|failure| match failure {
                TransferError::Io(io) => io_error(io),
                _ => damaged(&file.name),
            })?;
        }
    }
    let provider = manifest.cli.map(CoreProviderId::from);
    if let Some(provider) = provider {
        let here = cli_version(handler, provider).await;
        if here.is_none() || here != manifest.cli_version {
            let name = provider.display_name();
            let there = manifest.cli_version.as_deref().unwrap_or("unknown");
            let here = here.as_deref().unwrap_or("unknown");
            return Err(error(
                "cli-version-mismatch",
                format!(
                    "The chat ran on {name} {there}, and {name} here is {here}, so it didn't move."
                ),
                Some(&format!(
                    "Run the same {name} version on both, then move it again."
                )),
            ));
        }
    }
    let compressed = fs::read(folder.join(ROWS_FILE)).map_err(io_error)?;
    let mut rows: BackupRows = decompress(&compressed, ROWS_LIMIT)
        .and_then(|content| serde_json::from_slice(&content).ok())
        .ok_or_else(|| damaged("The chat's history"))?;
    upgrade(&mut rows, manifest.format_version);
    if let (Some(provider), Some(native)) = (provider, &manifest.native_session_id) {
        core.release_session(provider, native).await;
    }
    let arrival = match (&manifest.repo, &handler.sessions) {
        (None, _) => Arrival::Scratch,
        (Some(repo), SessionPlace::Archives(_)) => Arrival::Remote(RemoteRepo {
            repository: repo.repository.clone(),
            git_ref: repo.branch.clone(),
        }),
        (Some(repo), SessionPlace::Home(_)) => {
            let drives = core.store().drives().await.map_err(store)?;
            let chosen = (drives.into_iter())
                .find(|drive| drive.id == handoff_id)
                .and_then(|drive| drive.repo_folder);
            let clone = find_clone(&core, &repo.repository, chosen.as_deref()).await?;
            repo::fetch_start(&clone, &repo.start)?;
            Arrival::Worktree {
                clone,
                base_commit: repo.start.clone(),
            }
        }
    };
    let session = provider.zip(manifest.native_session_id.as_deref());
    let kept = match session {
        Some((provider, native)) => Some(SessionPlace::kept_as(
            cli(provider)?,
            native,
            &manifest.conversation_id,
        )),
        None => None,
    };
    let mut placed = Ok(());
    let accepted = core
        .accept_move(handoff_id, conversation_id, &rows, arrival, |workdir| {
            match (&manifest.repo, &kept) {
                (Some(repo), Some(kept)) => {
                    let bundle = folder.join(REPO_FILE);
                    handler.sessions.place_repo(kept, repo, &bundle, workdir)?;
                }
                _ => unpack_workspace(&folder.join(WORKSPACE_FILE), workdir)?,
            }
            if let Some((provider, native)) = session {
                placed = cli(provider).and_then(|cli| {
                    handler.sessions.place(
                        cli,
                        native,
                        &manifest.conversation_id,
                        &folder.join(SESSION_FILE),
                        workdir,
                    )
                });
                if placed.is_err() {
                    return Err(io::Error::other("the session can't be placed"));
                }
            }
            Ok(())
        })
        .await;
    placed?;
    match accepted {
        Err(AppError::ConversationPersistence {
            source: StoreError::InvalidData {
                entity: "backup", ..
            },
            ..
        }) => return Err(damaged("The chat's history")),
        accepted => accepted?,
    }
    let _ = fs::remove_dir_all(&folder);
    summary(&core, conversation_id).await
}

async fn summary(
    core: &PromptingTime,
    conversation_id: ConversationId,
) -> Result<ConversationSummary, CommandError> {
    Ok(core
        .load_conversation_overview(conversation_id)
        .await?
        .into())
}

/// The clone of `repository` on this Mac a task on it moving here lands in: `chosen`, the folder
/// Matt chose, or else the first of the folders of the Mac's chats that is one.
async fn find_clone(
    core: &PromptingTime,
    repository: &str,
    chosen: Option<&Path>,
) -> Result<PathBuf, CommandError> {
    if let Some(chosen) = chosen {
        return repo::clone_of(chosen, repository).ok_or_else(|| {
            error(
                "move-refused",
                format!("{} isn't a clone of {repository}.", chosen.display()),
                Some("Choose the folder of your clone of it."),
            )
        });
    }
    let roots = core.store().project_roots().await.map_err(store)?;
    (roots.iter())
        .find_map(|root| repo::clone_of(root, repository))
        .ok_or_else(|| {
            error(
                "repo-folder-needed",
                format!("Prompting Time knows no clone of {repository} on this Mac."),
                Some("Choose the folder that holds it."),
            )
        })
}

/// The source's last step: marks its copy moved. A repeat does nothing. The cloud lets go of a
/// task on a repo's store, and of its carry folder.
pub(crate) async fn finish(handler: &Handler, handoff_id: &str) -> Result<(), CommandError> {
    let core = handler.core()?;
    let record = record(&core, handoff_id, HandoffRole::Source)
        .await?
        .ok_or_else(not_found)?;
    match record.step {
        HandoffStep::Finished => return Ok(()),
        HandoffStep::Exported => {}
        step => return Err(ended(step)),
    }
    core.store()
        .step_handoff(handoff_id, HandoffStep::Exported, HandoffStep::Finished)
        .await
        .map_err(store)?;
    let _ = fs::remove_dir_all(folder(&core, handoff_id)?);
    if let SessionPlace::Archives(sessions) = &handler.sessions {
        let conversation_id = record.conversation_id;
        let source = core
            .store()
            .move_source(conversation_id)
            .await
            .map_err(store)?;
        if source.workspace.remote.is_some() {
            core.release_conversation(conversation_id).await;
            if let (Some(Ok(cli)), Some(native)) =
                (source.provider.map(cli), &source.native_session_id)
            {
                let kept = SessionPlace::kept_as(cli, native, &conversation_id.to_string());
                let _ = fs::remove_dir_all(sessions.join(&kept));
                let _ = fs::remove_dir_all(sessions.join(format!("{kept}.store-pack")));
            }
        }
    }
    Ok(())
}

/// Calls the move off here: the source's chat takes turns again, and the destination accepts it
/// no more. Refused once the destination accepted it, or the source finished it.
pub(crate) async fn abort(handler: &Handler, handoff_id: &str) -> Result<(), CommandError> {
    let core = handler.core()?;
    let record = core
        .store()
        .handoff(handoff_id)
        .await
        .map_err(store)?
        .ok_or_else(not_found)?;
    let from = match record.step {
        HandoffStep::Aborted => return Ok(()),
        HandoffStep::Exported | HandoffStep::Receiving => record.step,
        HandoffStep::Accepted | HandoffStep::Finished => {
            return Err(error(
                "handoff-accepted",
                "The chat has already moved, so the move can't be called off.",
                None,
            ));
        }
    };
    core.store()
        .step_handoff(handoff_id, from, HandoffStep::Aborted)
        .await
        .map_err(store)?;
    let _ = fs::remove_dir_all(folder(&core, handoff_id)?);
    Ok(())
}

pub(crate) async fn status(
    handler: &Handler,
    handoff_id: &str,
) -> Result<HandoffStatus, CommandError> {
    let core = handler.core()?;
    let record = core.store().handoff(handoff_id).await.map_err(store)?;
    Ok(match record.map(|record| record.step) {
        None => HandoffStatus::NotSeen,
        Some(HandoffStep::Exported) => HandoffStatus::Exported,
        Some(HandoffStep::Receiving) => HandoffStatus::Receiving,
        Some(HandoffStep::Accepted) => HandoffStatus::Accepted,
        Some(HandoffStep::Finished) => HandoffStatus::Finished,
        Some(HandoffStep::Aborted) => HandoffStatus::Aborted,
    })
}

/// The Mac's ends of a move: its own handler, and the cloud instance through `cloud`.
struct Ends<'a, F> {
    local: &'a Handler,
    cloud: &'a F,
    to: Place,
}

/// Why a drive stopped: the cloud couldn't be reached, or a call-off was cut short, and the move
/// goes on at the next reconnect; or an end refused a step.
enum Stop {
    Lost(CommandError),
    Refused(CommandError),
}

impl From<CommandError> for Stop {
    fn from(error: CommandError) -> Self {
        match LOST_CONNECTION.contains(&error.code.as_ref()) {
            true => Stop::Lost(error),
            false => Stop::Refused(error),
        }
    }
}

impl Stop {
    fn error(self) -> CommandError {
        match self {
            Stop::Lost(error) | Stop::Refused(error) => error,
        }
    }
}

impl<F, Fut> Ends<'_, F>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    async fn call<T: TryFrom<Response, Error = CommandError>>(
        &self,
        source: bool,
        request: Request,
    ) -> Result<T, Stop> {
        let local = (self.to == Place::Mac) != source;
        let response = match local {
            true => self.local.handle(request, &|_| {}).await,
            false => (self.cloud)(request).await,
        };
        Ok(response.and_then(TryInto::try_into)?)
    }

    async fn status(&self, source: bool, handoff_id: &str) -> Result<HandoffStatus, Stop> {
        let request = HandoffRequest {
            handoff_id: handoff_id.to_owned(),
        };
        self.call(source, Request::HandoffStatus(request)).await
    }

    async fn step(
        &self,
        source: bool,
        handoff_id: &str,
        step: fn(HandoffRequest) -> Request,
    ) -> Result<(), Stop> {
        let request = step(HandoffRequest {
            handoff_id: handoff_id.to_owned(),
        });
        self.call(source, request).await
    }

    /// The destination's copy, once it accepted the move.
    async fn moved(&self, conversation_id: &str) -> Result<ConversationSummary, Stop> {
        let request = LoadConversationRequest {
            conversation_id: conversation_id.to_owned(),
        };
        self.call(false, Request::LoadConversation(request)).await
    }

    /// Runs the move's steps from wherever it stopped, and ends with the destination's copy.
    async fn drive(
        &self,
        handoff_id: &str,
        conversation_id: &str,
    ) -> Result<ConversationSummary, Stop> {
        match self.status(false, handoff_id).await? {
            HandoffStatus::Accepted => {
                self.step(true, handoff_id, Request::FinishHandoff).await?;
                return self.moved(conversation_id).await;
            }
            HandoffStatus::Aborted => return Err(self.call_off(handoff_id).await),
            _ => {}
        }
        let export = ExportHandoffRequest {
            handoff_id: handoff_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
            direction: match self.to {
                Place::Cloud => MoveDirection::ToCloud,
                Place::Mac => MoveDirection::ToMac,
            },
        };
        let sent = async {
            self.go_on(handoff_id).await?;
            let manifest: HandoffManifest = self.call(true, Request::ExportHandoff(export)).await?;
            let missing: MissingParts = self
                .call(false, Request::ReceiveHandoff(Box::new(manifest)))
                .await?;
            for part in missing.parts {
                self.go_on(handoff_id).await?;
                let chunk: BackupChunk = self
                    .call(true, Request::ReadHandoffPart(part.clone()))
                    .await?;
                let write = WriteHandoffPartRequest {
                    handoff_id: part.handoff_id,
                    file: part.file,
                    index: part.index,
                    bytes: chunk.bytes,
                };
                let () = self.call(false, Request::WriteHandoffPart(write)).await?;
            }
            self.go_on(handoff_id).await?;
            let request = HandoffRequest {
                handoff_id: handoff_id.to_owned(),
            };
            self.call::<ConversationSummary>(false, Request::AcceptHandoff(request))
                .await
        };
        let moved = match sent.await {
            Err(Stop::Refused(error)) => {
                // Called off from here, so a call-off cut short ends at the next reconcile.
                if let Ok(core) = self.local.core() {
                    let _ = core.store().cancel_drive(handoff_id).await;
                }
                return Err(match self.call_off(handoff_id).await {
                    Stop::Lost(_) => Stop::Lost(error),
                    _ => Stop::Refused(error),
                });
            }
            moved => moved?,
        };
        self.step(true, handoff_id, Request::FinishHandoff).await?;
        Ok(moved)
    }

    /// Refuses to go on once Matt called the move off; "Call off the move" waits for this drive.
    async fn go_on(&self, handoff_id: &str) -> Result<(), Stop> {
        let core = self.local.core().map_err(CommandError::from)?;
        match core
            .store()
            .drive_cancelled(handoff_id)
            .await
            .map_err(store)?
        {
            true => Err(Stop::Refused(error(
                "move-cancelled",
                "The move was called off.",
                None,
            ))),
            false => Ok(()),
        }
    }

    /// Calls the move off on both ends, the destination first so it can't accept it after the
    /// source takes turns again; once accepted, finishes it instead. A call-off cut short, however
    /// it failed, stops as lost, so it goes on at the next reconcile.
    async fn call_off(&self, handoff_id: &str) -> Stop {
        let called_off = async {
            match self.status(false, handoff_id).await? {
                HandoffStatus::Accepted => {
                    self.step(true, handoff_id, Request::FinishHandoff).await?;
                    return Ok(false);
                }
                HandoffStatus::NotSeen | HandoffStatus::Aborted => {}
                _ => self.step(false, handoff_id, Request::AbortHandoff).await?,
            }
            if self.status(true, handoff_id).await? != HandoffStatus::NotSeen {
                self.step(true, handoff_id, Request::AbortHandoff).await?;
            }
            Ok::<_, Stop>(true)
        };
        match called_off.await {
            Ok(true) => Stop::Refused(error("move-cancelled", "The move was called off.", None)),
            Ok(false) => Stop::Refused(error(
                "handoff-accepted",
                "The chat had already moved, so the move wasn't called off.",
                None,
            )),
            Err(stop) => Stop::Lost(stop.error()),
        }
    }
}

/// Moves `conversation_id` `direction`, the Mac driving: `local` is the Mac's handler and `cloud`
/// calls the cloud instance. A task on a repo moving to the Mac lands in `repo_folder`, Matt's
/// clone, or one the Mac's chats use; with neither, it doesn't start ("repo-folder-needed").
/// Returns the chat's copy at its destination. A move cut off by the connection goes on at
/// `reconcile_moves`; one an end refuses is called off.
pub async fn move_conversation<F, Fut>(
    local: &Handler,
    cloud: F,
    conversation_id: &str,
    direction: MoveDirection,
    repo_folder: Option<&Path>,
) -> Result<ConversationSummary, CommandError>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    let conversation = parse_conversation_id(conversation_id)?;
    let _driving = local.driving.lock().await;
    let core = local.core()?;
    let clone = match direction {
        MoveDirection::ToCloud => None,
        MoveDirection::ToMac => {
            let request = Request::LoadConversation(LoadConversationRequest {
                conversation_id: conversation_id.to_owned(),
            });
            let chat: ConversationSummary = cloud(request).await.and_then(TryInto::try_into)?;
            match chat.remote {
                Some(remote) => Some(find_clone(&core, &remote.repository, repo_folder).await?),
                None => None,
            }
        }
    };
    let handoff_id = Uuid::new_v4().to_string();
    let to = direction.place();
    core.store()
        .start_drive(&handoff_id, conversation, to, clone.as_deref())
        .await
        .map_err(store)?;
    let ends = Ends {
        local,
        cloud: &cloud,
        to,
    };
    match ends.drive(&handoff_id, conversation_id).await {
        Err(Stop::Lost(error)) => Err(error),
        done => {
            let _ = core.store().end_drive(&handoff_id).await;
            done.map_err(Stop::error)
        }
    }
}

/// Takes up the moves the Mac drives that were cut off, as at a start or a reconnect: each goes on
/// from where it stopped, or is called off if Matt called it off.
pub async fn reconcile_moves<F, Fut>(local: &Handler, cloud: F) -> Result<(), CommandError>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    let _driving = local.driving.lock().await;
    let core = local.core()?;
    for drive in core.store().drives().await.map_err(store)? {
        let ends = Ends {
            local,
            cloud: &cloud,
            to: drive.to,
        };
        let conversation_id = drive.conversation_id.to_string();
        match ends.drive(&drive.id, &conversation_id).await {
            Err(Stop::Lost(error)) => return Err(error),
            _ => core.store().end_drive(&drive.id).await.map_err(store)?,
        }
    }
    Ok(())
}

/// Calls off the moves of `conversation_id` the Mac drives, unless the destination accepted one,
/// which then finishes.
pub async fn cancel_move<F, Fut>(
    local: &Handler,
    cloud: F,
    conversation_id: &str,
) -> Result<(), CommandError>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Result<Response, CommandError>>,
{
    let conversation = parse_conversation_id(conversation_id)?;
    local
        .core()?
        .store()
        .cancel_drives(conversation)
        .await
        .map_err(store)?;
    reconcile_moves(local, cloud).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_without_a_format_version_is_damaged_and_a_newer_one_asks_for_an_update() {
        for version in ["", r#""formatVersion": -1,"#, r#""formatVersion": "1","#] {
            let manifest = format!(r#"{{{version} "handoffId": "invented"}}"#);
            let refused = read_manifest(manifest.as_bytes()).unwrap_err();
            assert_eq!(refused.code, "damaged", "{version}");
        }
        let refused = read_manifest(br#"{"formatVersion": 4}"#).unwrap_err();
        assert_eq!(refused.code, "update-required");
    }

    #[test]
    fn a_session_moved_in_format_1_or_2_has_seen_no_message_and_one_in_format_3_its_count() {
        let session = serde_json::json!({"provider": "claude", "context_through_sequence": 812});
        for (version, seen) in [(1, 0), (2, 0), (3, 812)] {
            let mut rows = BackupRows::from([(
                "provider_sessions".to_owned(),
                vec![session.as_object().unwrap().clone()],
            )]);
            upgrade(&mut rows, version);
            assert_eq!(
                rows["provider_sessions"][0]["context_through_sequence"],
                seen
            );
        }
    }
}
