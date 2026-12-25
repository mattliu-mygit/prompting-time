//! "Sync with cloud" between two hosts in one test: a cloud host whose finished tasks are exported,
//! and a Mac host that downloads them in parts and restores copies. The agents are stand-in
//! `claude`s; every value here is invented.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once};
use std::time::Duration;

use eevee_os::spawn::Spawn;
use prompting_time_api::transfer::{self, FileManifest};
use prompting_time_api::{
    AgentChoices, ApprovalListKind, ApprovalPage, ApprovalResponse, BACKUP_FORMAT_VERSION,
    BackupChunk, BackupContents, BackupManifest, BackupSummary, BackupTask, CommandError,
    ContextTokens, ConversationPage, ConversationSummary, ConversationWorkspaceRequest, CopyState,
    CreateConversationRequest, ExportBackupRequest, Host, HostOptions, ListConversationsRequest,
    ListModelChoicesRequest, LoadApprovalsRequest, LoadBackupRequest, LoadConversationRequest,
    LoadTimelineRequest, OnChanged, ProviderId, ReadBackupChunkRequest, Request,
    RespondToApprovalRequest, Response, RestoreBackupRequest, RestoreOutcome, RestoreResult,
    RollupStatus, RoutingProfile, SetModelChoiceRequest, SetRoutingProfileRequest,
    SubmitMessageRequest, TimelinePage, Tokens, keep_out_of_backups, sync_with_cloud,
};
use prompting_time_core::providers::ProviderHealth;
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio::time::timeout;

const STAND_IN: &str = include_str!("../../prompting-time-core/tests/fixtures/claude_stand_in.py");
/// The stand-in's turn: it asks to write a file, and once allowed, answers with what it read of
/// the cloud's environment and a Slack-like token.
const TURN: &str = "\
permission()
answer_to('request-1')
assistant([{'type':'text','text':'INVENTED-ANSWER ' + os.environ.get('PT_INVENTED_BACKUP_TOKEN', 'unset') + ' xoxb-invented-0123'}])
result()";
/// A secret in the cloud's environment, by a name that says so.
const SECRET: &str = "invented-backup-secret-4711";
/// One of the cloud's own secrets, which it withholds from agent CLIs, by a name that doesn't say
/// so and of letters alone.
const WITHHELD: (&str, &str) = ("PT_INVENTED_WITHHELD", "InventedWithheldLettersOnly");
/// A token in a login the cloud saved, which looks like no known token.
const LOGIN_TOKEN: &str = "inventedLoginAccessToken0123";
const WAIT: Duration = Duration::from_secs(20);

/// Every test sets the same variable before it starts a host, so no host reads the environment
/// while it changes.
fn seed_environment() {
    static SEED: Once = Once::new();
    // SAFETY: the first test sets them before any host or stand-in starts, and none sets them again.
    SEED.call_once(|| unsafe {
        std::env::set_var("PT_INVENTED_BACKUP_TOKEN", SECRET);
        std::env::set_var(WITHHELD.0, WITHHELD.1);
    });
}

/// Writes `body` to `path` as an executable through `sh`, so this process never holds `path` open
/// for writing: a child another test thread forks meanwhile would inherit it, and Linux refuses to
/// run a file held open for writing ("Text file busy").
fn executable(path: &Path, body: &str) {
    let mut sh = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn_locked()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

struct Pair {
    folder: TempDir,
    cloud: Host,
    mac: Host,
}

impl Pair {
    async fn start() -> Self {
        Self::start_with(|_| TURN.to_owned()).await
    }

    /// A pair whose stand-ins take the turn `turn` gives for the host's own home, where its CLIs
    /// keep their sessions.
    async fn start_with(turn: impl Fn(&Path) -> String) -> Self {
        seed_environment();
        let folder = tempfile::tempdir().unwrap();
        let host = |name: &str| {
            let cli = folder.path().join(name).join("cli");
            let home = folder.path().join(name).join("home");
            fs::create_dir_all(&cli).unwrap();
            fs::create_dir_all(&home).unwrap();
            executable(
                &cli.join("claude"),
                &format!("{STAND_IN}\n{}\n", turn(&home)),
            );
            Host::start(HostOptions {
                data_dir: folder.path().join(name).join("data"),
                plugin_state_dir: None,
                plugin_cache_dir: None,
                withheld_variables: &[WITHHELD.0],
                plugin_users: false,
                forge_key_file: None,
                storage_helper: None,
                max_root_runs: 4,
                codex_signed_in: Some(false),
                cli_dir: Some(cli),
                // The stand-in's health without starting it, which a loaded machine can take
                // longer than the check's 5 s to do.
                claude_health: Some(ProviderHealth::Healthy {
                    version: "2.1.314".to_owned(),
                }),
                sandboxes: None,
                cli_home: Some(home),
                forge: None,
            })
        };
        let (cloud, mac) = tokio::join!(host("cloud"), host("mac"));
        Self { folder, cloud, mac }
    }

    fn backups(&self) -> PathBuf {
        self.folder.path().join("mac/data/backups")
    }

    /// Syncs the Mac with the cloud, each cloud call going through `wire` first, which may fail it
    /// or change its answer.
    async fn sync_through(
        &self,
        wire: impl Fn(&Request, Result<Response, CommandError>) -> Result<Response, CommandError>,
    ) -> Result<Option<BackupSummary>, CommandError> {
        sync_with_cloud(self.mac.handler(), |request| {
            let wire = &wire;
            async move {
                let answer = self.cloud.handler().handle(request.clone(), &|_| {}).await;
                wire(&request, answer)
            }
        })
        .await
    }

    async fn sync(&self) -> BackupSummary {
        self.sync_through(|_, answer| answer)
            .await
            .unwrap()
            .expect("a backup")
    }

    async fn shutdown(&self) {
        tokio::join!(self.cloud.shutdown(), self.mac.shutdown());
    }
}

async fn call<T: TryFrom<Response, Error = CommandError>>(host: &Host, request: Request) -> T {
    host.handler()
        .handle(request, &|_| {})
        .await
        .unwrap()
        .try_into()
        .unwrap()
}

async fn load(host: &Host, conversation_id: &str) -> ConversationSummary {
    let request = LoadConversationRequest {
        conversation_id: conversation_id.to_owned(),
    };
    call(host, Request::LoadConversation(request)).await
}

/// Sends `text` to `conversation_id`, allows the write it asks for, and waits until it finishes.
async fn finish_turn(host: &Host, conversation_id: &str, text: &str) {
    let submit = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: conversation_id.to_owned(),
        text: text.to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: uuid::Uuid::now_v7().to_string(),
    });
    host.handler().handle(submit, &|_| {}).await.unwrap();
    timeout(WAIT, async {
        loop {
            let pending: ApprovalPage = call(
                host,
                Request::LoadApprovals(LoadApprovalsRequest {
                    conversation_id: conversation_id.to_owned(),
                    cursor: None,
                    limit: 10,
                    kind: ApprovalListKind::Pending,
                }),
            )
            .await;
            if let Some(approval) = pending.items.first() {
                let answer = RespondToApprovalRequest {
                    approval_id: approval.id.clone(),
                    response: ApprovalResponse::Approved,
                };
                let _: () = call(host, Request::RespondToApproval(answer)).await;
            }
            if load(host, conversation_id).await.rollup_status == Some(RollupStatus::Completed) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the turn never finished");
}

/// A projectless task on `host` that has finished one turn.
async fn finished_task(host: &Host, title: &str) -> ConversationSummary {
    let create = Request::CreateConversation(CreateConversationRequest {
        title: title.to_owned(),
        objective: String::new(),
        constraints: Vec::new(),
        workspace: ConversationWorkspaceRequest::Projectless,
        routing_profile: RoutingProfile::Balanced,
    });
    let task: ConversationSummary = call(host, create).await;
    finish_turn(host, &task.id, "Invented question?").await;
    load(host, &task.id).await
}

/// What a chat's timeline shows: each item's kind, role and text, and its approvals' statuses.
async fn timeline(host: &Host, conversation_id: &str) -> Vec<String> {
    let request = LoadTimelineRequest {
        conversation_id: conversation_id.to_owned(),
        cursor: None,
        limit: 200,
    };
    let page: TimelinePage = call(host, Request::LoadTimeline(request)).await;
    let items = page
        .items
        .iter()
        .map(|item| format!("{:?} {:?} {}", item.kind, item.role, item.content));
    let history: ApprovalPage = call(
        host,
        Request::LoadApprovals(LoadApprovalsRequest {
            conversation_id: conversation_id.to_owned(),
            cursor: None,
            limit: 10,
            kind: ApprovalListKind::History,
        }),
    )
    .await;
    let approvals = history
        .items
        .iter()
        .map(|approval| format!("approval {:?} {}", approval.status, approval.operation));
    items.chain(approvals).collect()
}

async fn load_backup(host: &Host, backup_id: &str) -> Result<BackupContents, CommandError> {
    let request = Request::LoadBackup(LoadBackupRequest {
        backup_id: backup_id.to_owned(),
    });
    host.handler().handle(request, &|_| {}).await?.try_into()
}

async fn restore(
    host: &Host,
    backup_id: &str,
    task: &str,
    on_changed: OnChanged,
) -> Result<RestoreOutcome, CommandError> {
    let request = Request::RestoreBackup(RestoreBackupRequest {
        backup_id: backup_id.to_owned(),
        conversation_ids: vec![task.to_owned()],
        on_changed,
    });
    host.handler().handle(request, &|_| {}).await?.try_into()
}

/// Every file under `folder`, with each zstd file's content.
fn files(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        if path.extension().is_some_and(|extension| extension == "zst") {
            found.push((path.clone(), zstd::decode_all(bytes.as_slice()).unwrap()));
        }
        found.push((path, bytes));
    }
    found
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[tokio::test]
async fn sync_then_restore_gives_a_copy_with_the_timeline_and_leaves_the_cloud_task_unchanged() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented cloud task").await;
    let before = timeline(&pair.cloud, &task.id).await;
    assert!(
        before.iter().any(|line| line.contains("INVENTED-ANSWER")),
        "{before:?}"
    );
    assert!(
        before
            .iter()
            .any(|line| line.starts_with("approval Approved")),
        "{before:?}"
    );

    let backup = pair.sync().await;
    assert_eq!(backup.task_count, 1);
    let folders: Vec<_> = fs::read_dir(pair.backups()).unwrap().collect();
    assert_eq!(
        folders.len(),
        1,
        "only the dated folder; nothing left incoming"
    );
    let folder = folders[0].as_ref().unwrap().path();
    let file = folder.join(format!("{}.zst", task.id));
    for path in [folder.join("manifest.json"), file] {
        assert!(
            fs::metadata(&path).unwrap().permissions().readonly(),
            "{path:?}"
        );
    }
    let contents = load_backup(&pair.mac, &backup.id).await.unwrap();
    assert_eq!(contents.tasks.len(), 1);
    assert_eq!(contents.tasks[0].title, "Invented cloud task");
    assert_eq!(contents.tasks[0].copy, CopyState::None);

    let restored = restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    assert_eq!(restored.tasks[0].result, RestoreResult::Restored);
    let copy_id = restored.tasks[0].local_id.clone().unwrap();
    assert_ne!(copy_id, task.id);
    let copy = load(&pair.mac, &copy_id).await;
    assert_eq!(copy.title, "Invented cloud task");
    assert_eq!(copy.restored_from, Some(backup.created_at.clone()));
    assert!(!copy.archived);
    let copied = timeline(&pair.mac, &copy_id).await;
    assert_eq!(
        copied,
        before
            .iter()
            .map(|line| line
                .replace(SECRET, "[redacted]")
                .replace("xoxb-invented-0123", "[redacted]"))
            .collect::<Vec<_>>()
    );
    assert_eq!(timeline(&pair.cloud, &task.id).await, before);
    assert_eq!(load(&pair.cloud, &task.id).await, task);

    // Restoring it again skips it, and the backup says the Mac has it.
    let again = restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    assert_eq!(again.tasks[0].result, RestoreResult::Skipped);
    assert_eq!(again.tasks[0].local_id, None);
    let contents = load_backup(&pair.mac, &backup.id).await.unwrap();
    assert_eq!(contents.tasks[0].copy, CopyState::Same);

    // The copy continues on the Mac, with the cloud's conversation as its context.
    finish_turn(&pair.mac, &copy_id, "INVENTED-FOLLOW-UP").await;
    let prompts = fs::read_to_string(pair.folder.path().join("mac/cli/prompts")).unwrap();
    let prompt = prompts.lines().last().unwrap();
    assert!(
        prompt.contains("INVENTED-FOLLOW-UP") && prompt.contains("INVENTED-ANSWER"),
        "{prompt}"
    );
    pair.shutdown().await;
}

/// The picker's settings go through the handler, and a restored copy keeps the models and the
/// routing profile the task chose.
#[tokio::test]
async fn a_restored_copy_keeps_the_models_and_routing_profile_the_task_chose() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented models").await;
    let choose = Request::SetModelChoice(SetModelChoiceRequest {
        conversation_id: task.id.clone(),
        provider: ProviderId::Claude,
        model: Some("opus".to_owned()),
    });
    call::<()>(&pair.cloud, choose).await;
    let route = Request::SetRoutingProfile(SetRoutingProfileRequest {
        conversation_id: task.id.clone(),
        routing_profile: RoutingProfile::UsageBalance,
    });
    call::<()>(&pair.cloud, route).await;
    let task = load(&pair.cloud, &task.id).await;
    let chosen = std::collections::BTreeMap::from([(ProviderId::Claude, "opus".to_owned())]);
    assert_eq!(task.model_choices, chosen);
    assert_eq!(task.routing_profile, RoutingProfile::UsageBalance);

    let backup = pair.sync().await;
    let restored = restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let copy = load(&pair.mac, restored.tasks[0].local_id.as_ref().unwrap()).await;
    assert_eq!(copy.model_choices, chosen);
    assert_eq!(copy.routing_profile, RoutingProfile::UsageBalance);

    // Claude's list is eevee-chat's own, which no CLI is asked for.
    let list = Request::ListModelChoices(ListModelChoicesRequest {
        provider: ProviderId::Claude,
        refresh: false,
    });
    let choices: AgentChoices = call(&pair.mac, list).await;
    assert_eq!(choices.ai, ProviderId::Claude);
    assert!(
        (choices.families.iter())
            .any(|family| family.options.iter().any(|option| option.model == "opus")),
        "{choices:?}"
    );
    pair.shutdown().await;
}

#[tokio::test]
async fn a_changed_task_offers_keep_both_or_replace() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented changing task").await;
    let first = pair.sync().await;
    let restored = restore(&pair.mac, &first.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let first_copy = restored.tasks[0].local_id.clone().unwrap();

    finish_turn(&pair.cloud, &task.id, "Invented second question?").await;
    let second = pair.sync().await;
    assert_eq!(
        second.task_count, 1,
        "only the task changed since the first sync"
    );
    let contents = load_backup(&pair.mac, &second.id).await.unwrap();
    assert_eq!(contents.tasks[0].copy, CopyState::Changed);

    let replaced = restore(&pair.mac, &second.id, &task.id, OnChanged::Replace)
        .await
        .unwrap();
    assert_eq!(replaced.tasks[0].result, RestoreResult::Replaced);
    let second_copy = replaced.tasks[0].local_id.clone().unwrap();
    assert!(
        load(&pair.mac, &first_copy).await.archived,
        "the replaced copy is archived"
    );
    assert!(
        timeline(&pair.mac, &second_copy)
            .await
            .iter()
            .any(|line| line.contains("Invented second question?"))
    );

    // The first backup's version differs from the copy here now; keeping both adds a copy.
    let contents = load_backup(&pair.mac, &first.id).await.unwrap();
    assert_eq!(contents.tasks[0].copy, CopyState::Changed);
    let kept = restore(&pair.mac, &first.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    assert_eq!(kept.tasks[0].result, RestoreResult::Restored);
    let third_copy = kept.tasks[0].local_id.clone().unwrap();
    assert!(!load(&pair.mac, &second_copy).await.archived);
    assert!(!load(&pair.mac, &third_copy).await.archived);
    pair.shutdown().await;
}

/// A turn that keeps each prompt, with the cloud's secret, in its session's transcript where
/// Claude keeps it in `home`, in the project folder named after the folder it runs in, and answers
/// with how many lines the transcript held before.
fn remembering(home: &Path) -> String {
    format!(
        "\
project = pathlib.Path({home:?}) / '.claude/projects' / ''.join(c if c.isascii() and c.isalnum() else '-' for c in os.getcwd())
project.mkdir(parents=True, exist_ok=True)
transcript = project / (session + '.jsonl')
earlier = transcript.read_text().splitlines() if transcript.exists() else []
with open(transcript, 'a') as file:
    file.write(json.dumps([prompt['message']['content'], os.environ.get('PT_INVENTED_BACKUP_TOKEN')]) + '\\n')
assistant([{{'type':'text','text':'EARLIER %d' % len(earlier)}}])
result()"
    )
}

/// The arguments the stand-in `claude` of `host` ("cloud" or "mac") last ran with.
fn last_args(pair: &Pair, host: &str) -> Vec<String> {
    let args = fs::read_to_string(pair.folder.path().join(host).join("cli/args")).unwrap();
    serde_json::from_str(&args).unwrap()
}

fn answered(said: &[String], answer: &str) -> bool {
    said.iter().any(|line| line.ends_with(answer))
}

#[tokio::test]
async fn a_restored_claude_chat_resumes_its_session_and_a_second_copy_continues_from_its_messages()
{
    let pair = Pair::start_with(remembering).await;
    let task = finished_task(&pair.cloud, "Invented remembered task").await;
    assert!(answered(
        &timeline(&pair.cloud, &task.id).await,
        "EARLIER 0"
    ));
    let session = last_args(&pair, "cloud")
        .iter()
        .find_map(|arg| arg.strip_prefix("--session-id=").map(str::to_owned))
        .expect("the turn started a session");

    let backup = pair.sync().await;
    // The backup carries the session with the cloud's secret blanked.
    let folder = backup_folder(&pair.backups(), &backup.id);
    let content = zstd::decode_all(
        fs::read(folder.join(format!("{}.zst", task.id)))
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    let file: serde_json::Value = serde_json::from_slice(&content).unwrap();
    let archive = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        file["session"]["archive"].as_str().unwrap(),
    )
    .unwrap();
    let mut tar = Vec::new();
    std::io::Read::read_to_end(
        &mut flate2::read::GzDecoder::new(archive.as_slice()),
        &mut tar,
    )
    .unwrap();
    assert!(contains(&tar, "Invented question?") && contains(&tar, "[redacted]"));
    assert!(!contains(&tar, SECRET));

    let restored = restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let copy = restored.tasks[0].local_id.clone().unwrap();
    finish_turn(&pair.mac, &copy, "INVENTED-FOLLOW-UP").await;
    assert!(last_args(&pair, "mac").contains(&format!("--resume={session}")));
    assert!(answered(&timeline(&pair.mac, &copy).await, "EARLIER 1"));
    let prompts = fs::read_to_string(pair.folder.path().join("mac/cli/prompts")).unwrap();
    let prompt = prompts.lines().last().unwrap();
    assert!(
        prompt.contains("INVENTED-FOLLOW-UP") && !prompt.contains("Invented question?"),
        "{prompt}"
    );

    // A second copy can't share the first one's session: it starts its own from the messages.
    finish_turn(&pair.cloud, &task.id, "Invented second question?").await;
    let second = pair.sync().await;
    let kept = restore(&pair.mac, &second.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    assert_eq!(kept.tasks[0].result, RestoreResult::Restored);
    let second_copy = kept.tasks[0].local_id.clone().unwrap();
    finish_turn(&pair.mac, &second_copy, "INVENTED-SECOND-FOLLOW-UP").await;
    let args = last_args(&pair, "mac");
    assert!(
        args.iter().any(|arg| arg.starts_with("--session-id=")),
        "{args:?}"
    );
    assert!(answered(
        &timeline(&pair.mac, &second_copy).await,
        "EARLIER 0"
    ));
    let prompts = fs::read_to_string(pair.folder.path().join("mac/cli/prompts")).unwrap();
    let prompt = prompts.lines().last().unwrap();
    assert!(
        prompt.contains("INVENTED-SECOND-FOLLOW-UP")
            && prompt.contains("Invented second question?"),
        "{prompt}"
    );
    pair.shutdown().await;
}

#[tokio::test]
async fn a_replacing_copy_takes_the_session_from_the_copies_it_archives() {
    let pair = Pair::start_with(remembering).await;
    let task = finished_task(&pair.cloud, "Invented replaced task").await;
    let session = last_args(&pair, "cloud")
        .iter()
        .find_map(|arg| arg.strip_prefix("--session-id=").map(str::to_owned))
        .expect("the turn started a session");
    let first = pair.sync().await;
    let restored = restore(&pair.mac, &first.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let first_copy = restored.tasks[0].local_id.clone().unwrap();
    finish_turn(&pair.mac, &first_copy, "INVENTED-FOLLOW-UP").await;

    // Each replacing copy resumes the cloud's session, though the copies it archives had it,
    // the first one twice over once the second took it.
    for (turn, earlier) in [("second", 2), ("third", 3)] {
        finish_turn(&pair.cloud, &task.id, &format!("Invented {turn} question?")).await;
        let backup = pair.sync().await;
        let replaced = restore(&pair.mac, &backup.id, &task.id, OnChanged::Replace)
            .await
            .unwrap();
        assert_eq!(replaced.tasks[0].result, RestoreResult::Replaced);
        let copy = replaced.tasks[0].local_id.clone().unwrap();
        finish_turn(&pair.mac, &copy, &format!("INVENTED-{turn}-FOLLOW-UP")).await;
        assert!(last_args(&pair, "mac").contains(&format!("--resume={session}")));
        let said = timeline(&pair.mac, &copy).await;
        assert!(answered(&said, &format!("EARLIER {earlier}")), "{said:?}");
    }
    assert!(load(&pair.mac, &first_copy).await.archived);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_backup_in_a_newer_format_is_refused_with_update_prompting_time() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let backup = pair.sync().await;
    let folder = fs::read_dir(pair.backups())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let manifest = folder.join("manifest.json");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::set_permissions(&manifest, fs::Permissions::from_mode(0o644)).unwrap();
    let newer = BACKUP_FORMAT_VERSION + 1;
    fs::write(
        &manifest,
        text.replace(
            &format!("\"formatVersion\": {BACKUP_FORMAT_VERSION}"),
            &format!("\"formatVersion\": {newer}"),
        ),
    )
    .unwrap();

    let refused = restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "update-required");
    assert_eq!(
        refused.action.as_deref(),
        Some("Update Prompting Time to restore it.")
    );
    assert_eq!(
        load_backup(&pair.mac, &backup.id).await.unwrap_err().code,
        "update-required"
    );
    pair.shutdown().await;
}

#[tokio::test]
async fn no_secret_from_the_clouds_environment_is_in_a_backup() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented leaky task").await;
    let said = timeline(&pair.cloud, &task.id).await.join("\n");
    assert!(
        said.contains(SECRET) && said.contains("xoxb-invented-0123"),
        "{said}"
    );

    let backup = pair.sync().await;
    let stored = files(&pair.backups());
    assert!(
        stored.len() >= 3,
        "the manifest, the task's file, and its content"
    );
    for (path, bytes) in &stored {
        assert!(!contains(bytes, SECRET), "{path:?} holds the secret");
        assert!(
            !contains(bytes, "xoxb-invented"),
            "{path:?} holds the token"
        );
        assert!(contains(bytes, "INVENTED") || !path.ends_with(".zst"));
    }
    let restored = restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let copied = timeline(&pair.mac, restored.tasks[0].local_id.as_ref().unwrap())
        .await
        .join("\n");
    assert!(
        copied.contains("INVENTED-ANSWER [redacted] [redacted]"),
        "{copied}"
    );
    pair.shutdown().await;
}

#[tokio::test]
async fn the_clouds_own_secrets_and_saved_logins_are_in_no_backup_whatever_they_look_like() {
    keep_out_of_backups(&format!(
        r#"{{"tokens": {{"access_token": "{LOGIN_TOKEN}", "account_id": "invented"}}}}"#
    ));
    let pair = Pair::start_with(|_| {
        format!(
            "assistant([{{'type':'text','text':'INVENTED-ANSWER {} {LOGIN_TOKEN}'}}])\nresult()",
            WITHHELD.1
        )
    })
    .await;
    let task = finished_task(&pair.cloud, "Invented known secrets").await;
    let said = timeline(&pair.cloud, &task.id).await.join("\n");
    assert!(
        said.contains(WITHHELD.1) && said.contains(LOGIN_TOKEN),
        "{said}"
    );

    pair.sync().await;
    for (path, bytes) in files(&pair.backups()) {
        assert!(
            !contains(&bytes, WITHHELD.1),
            "{path:?} holds the cloud's secret"
        );
        assert!(!contains(&bytes, LOGIN_TOKEN), "{path:?} holds the login");
    }
    let said = files(&pair.backups())
        .into_iter()
        .any(|(_, bytes)| contains(&bytes, "INVENTED-ANSWER [redacted] [redacted]"));
    assert!(said, "the backup holds the answer, blanked");
    pair.shutdown().await;
}

/// What a sync asked the cloud for: "export", or the file and part of each chunk.
fn asked(request: &Request) -> String {
    match request {
        Request::ExportBackup(_) => "export".to_owned(),
        Request::ReadBackupChunk(chunk) => format!("{} part {}", chunk.file, chunk.index),
        other => format!("{other:?}"),
    }
}

#[tokio::test]
async fn a_disconnect_mid_download_resumes_with_only_the_missing_parts() {
    let pair = Pair::start().await;
    let first = finished_task(&pair.cloud, "Invented first task").await;
    let second = finished_task(&pair.cloud, "Invented second task").await;
    let seen = Mutex::new(Vec::new());
    let cut = pair
        .sync_through(|request, answer| {
            seen.lock().unwrap().push(asked(request));
            match request {
                Request::ReadBackupChunk(chunk) if chunk.file.starts_with(&second.id) => {
                    Err(CommandError {
                        code: "outcome-unknown".into(),
                        message: "The invented connection dropped.".to_owned(),
                        action: None,
                    })
                }
                _ => answer,
            }
        })
        .await
        .unwrap_err();
    assert_eq!(cut.code, "outcome-unknown");
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "export".to_owned(),
            format!("{}.zst part 0", first.id),
            format!("{}.zst part 0", second.id)
        ]
    );

    seen.lock().unwrap().clear();
    let backup = pair
        .sync_through(|request, answer| {
            seen.lock().unwrap().push(asked(request));
            answer
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [format!("{}.zst part 0", second.id)]);
    assert_eq!(backup.task_count, 2);
    let titles: Vec<_> = load_backup(&pair.mac, &backup.id)
        .await
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| task.title)
        .collect();
    assert_eq!(titles, ["Invented first task", "Invented second task"]);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_corrupted_part_is_refused() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let refused = pair
        .sync_through(|_, answer| match answer {
            Ok(Response::BackupChunk(mut chunk)) => {
                chunk.bytes[0] ^= 1;
                Ok(Response::BackupChunk(chunk))
            }
            other => other,
        })
        .await
        .unwrap_err();
    assert_eq!(refused.code, "damaged");
    assert!(
        refused
            .message
            .starts_with("Part 1 of “Invented task” arrived damaged"),
        "{}",
        refused.message
    );
    let listed: Vec<BackupSummary> = call(&pair.mac, Request::ListBackups).await;
    assert!(listed.is_empty());
    let incoming: Vec<_> = fs::read_dir(pair.backups().join(".incoming"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(incoming, ["manifest.json"], "the damaged part wasn't kept");

    let seen = Mutex::new(Vec::new());
    let backup = pair
        .sync_through(|request, answer| {
            seen.lock().unwrap().push(asked(request));
            answer
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [format!("{}.zst part 0", task.id)]);
    let listed: Vec<BackupSummary> = call(&pair.mac, Request::ListBackups).await;
    assert_eq!(listed, [backup]);
    pair.shutdown().await;
}

/// The dated folder of the stored backup `backup_id`.
fn backup_folder(backups: &Path, backup_id: &str) -> PathBuf {
    let folders = fs::read_dir(backups)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    folders
        .filter(|folder| folder.join("manifest.json").exists())
        .find(|folder| {
            fs::read_to_string(folder.join("manifest.json"))
                .unwrap()
                .contains(backup_id)
        })
        .expect("the backup's folder")
}

#[tokio::test]
async fn a_manifest_naming_a_file_outside_its_folder_or_with_an_id_not_a_uuid_is_refused() {
    let pair = Pair::start().await;
    let bytes = b"invented task content".to_vec();
    let manifest = BackupManifest {
        format_version: BACKUP_FORMAT_VERSION,
        id: uuid::Uuid::new_v4().to_string(),
        created_at: 1,
        tasks: vec![BackupTask {
            conversation_id: uuid::Uuid::new_v4().to_string(),
            title: "Invented task".to_owned(),
            updated_at: 0,
            content_hash: transfer::sha256(&bytes),
            file: FileManifest {
                name: format!("{}.zst", uuid::Uuid::new_v4()),
                size: bytes.len() as u64,
                sha256: transfer::sha256(&bytes),
                parts: vec![transfer::sha256(&bytes)],
            },
        }],
    };
    let mut escaping = manifest.clone();
    // `.incoming`'s parent is the backups folder, whose parent is the data folder.
    escaping.tasks[0].file.name = "../../escaped.zst".to_owned();
    // The cloud would refuse every part of it, and a resumed sync would ask again each time.
    let not_a_uuid = BackupManifest {
        id: "not-a-uuid".to_owned(),
        ..manifest
    };
    for manifest in [escaping, not_a_uuid] {
        let seen = Mutex::new(Vec::new());
        let refused = sync_with_cloud(pair.mac.handler(), |request| {
            seen.lock().unwrap().push(asked(&request));
            let answer = match request {
                Request::ExportBackup(_) => Response::BackupManifest(manifest.clone()),
                _ => Response::BackupChunk(BackupChunk {
                    bytes: bytes.clone(),
                }),
            };
            async move { Ok(answer) }
        })
        .await
        .unwrap_err();
        assert_eq!(refused.code, "damaged");
        assert_eq!(*seen.lock().unwrap(), ["export"]);
        assert!(!pair.backups().join(".incoming").exists());
    }
    assert!(!pair.folder.path().join("mac/data/escaped.zst").exists());
    pair.shutdown().await;
}

/// A sync cut off by a dropped connection while it reads `.incoming`'s first part, which it keeps
/// for the next sync to resume.
async fn cut_off(pair: &Pair) {
    let cut = pair
        .sync_through(|request, answer| match request {
            Request::ReadBackupChunk(_) => Err(CommandError {
                code: "outcome-unknown".into(),
                message: "The invented connection dropped.".to_owned(),
                action: None,
            }),
            _ => answer,
        })
        .await
        .unwrap_err();
    assert_eq!(cut.code, "outcome-unknown");
}

#[tokio::test]
async fn a_resumed_download_the_cloud_refuses_gives_way_to_one_fresh_export() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let part = format!("{}.zst part 0", task.id);
    let seen = &Mutex::new(Vec::new());
    let sync = |refusal: Option<&'static str>| {
        seen.lock().unwrap().clear();
        pair.sync_through(move |request, answer| {
            seen.lock().unwrap().push(asked(request));
            match (request, refusal) {
                (Request::ReadBackupChunk(_), Some(code)) => Err(CommandError {
                    code: code.into(),
                    message: "Invented refusal.".to_owned(),
                    action: None,
                }),
                _ => answer,
            }
        })
    };

    // A connection lost again keeps the download to resume.
    cut_off(&pair).await;
    let lost = sync(Some("cloud-unreachable")).await.unwrap_err();
    assert_eq!(lost.code, "cloud-unreachable");
    assert_eq!(*seen.lock().unwrap(), [part.as_str()]);

    // The kept manifest names a part hash nothing the cloud sends matches, as one damaged on disk.
    let path = pair.backups().join(".incoming/manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["tasks"][0]["file"]["parts"][0] = serde_json::json!("0".repeat(64));
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let backup = sync(None).await.unwrap().expect("a backup");
    assert_eq!(backup.task_count, 1);
    assert_eq!(*seen.lock().unwrap(), [part.as_str(), "export", &part]);

    // A fresh export the cloud refuses too ends the sync, rather than exporting again.
    finish_turn(&pair.cloud, &task.id, "Invented next question?").await;
    cut_off(&pair).await;
    let refused = sync(Some("invalid-request")).await.unwrap_err();
    assert_eq!(refused.code, "invalid-request");
    assert_eq!(*seen.lock().unwrap(), [part.as_str(), "export", &part]);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_second_sync_while_one_runs_is_refused_and_the_first_finishes() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let (exporting, refused) = (&Notify::new(), &Notify::new());
    let cloud = pair.cloud.handler();
    let first = sync_with_cloud(pair.mac.handler(), |request| async move {
        if matches!(request, Request::ExportBackup(_)) {
            exporting.notify_one();
            refused.notified().await;
        }
        cloud.handle(request, &|_| {}).await
    });
    let second = async {
        exporting.notified().await;
        let second = sync_with_cloud(pair.mac.handler(), |request| async move {
            cloud.handle(request, &|_| {}).await
        })
        .await;
        refused.notify_one();
        second
    };
    let (first, second) = tokio::join!(first, second);
    let error = second.unwrap_err();
    assert_eq!(error.code, "sync-running");
    let backup = first.unwrap().expect("a backup");
    let contents = load_backup(&pair.mac, &backup.id).await.unwrap();
    assert_eq!(contents.tasks[0].conversation_id, task.id);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_damaged_or_newer_incoming_manifest_gives_way_to_a_fresh_export() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let incoming = pair.backups().join(".incoming");
    let left_behind: [&[u8]; 2] = [
        // A sync cut off while writing it.
        br#"{"formatVersion": 1, "id": "in"#,
        // One a newer Prompting Time left, before Matt went back to this one.
        br#"{"formatVersion": 2, "anything": "new"}"#,
    ];
    for manifest in left_behind {
        fs::create_dir_all(&incoming).unwrap();
        fs::write(incoming.join("manifest.json"), manifest).unwrap();
        let seen = Mutex::new(Vec::new());
        let backup = pair
            .sync_through(|request, answer| {
                seen.lock().unwrap().push(asked(request));
                answer
            })
            .await
            .unwrap()
            .expect("a backup");
        assert_eq!(backup.task_count, 1);
        assert_eq!(
            *seen.lock().unwrap(),
            ["export".to_owned(), format!("{}.zst part 0", task.id)]
        );
        assert!(!incoming.exists());
        // The next sync exports everything again: `since` is past the task's last change.
        finish_turn(&pair.cloud, &task.id, "Invented next question?").await;
    }
    pair.shutdown().await;
}

#[tokio::test]
async fn a_damaged_backup_file_leaves_the_copy_it_would_replace_in_place() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let first = pair.sync().await;
    let restored = restore(&pair.mac, &first.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let first_copy = restored.tasks[0].local_id.clone().unwrap();
    finish_turn(&pair.cloud, &task.id, "Invented second question?").await;
    let second = pair.sync().await;

    let file = backup_folder(&pair.backups(), &second.id).join(format!("{}.zst", task.id));
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let mut bytes = fs::read(&file).unwrap();
    bytes[0] ^= 1;
    fs::write(&file, &bytes).unwrap();

    let refused = restore(&pair.mac, &second.id, &task.id, OnChanged::Replace)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "damaged");
    assert!(!load(&pair.mac, &first_copy).await.archived);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_backup_dated_ahead_of_the_clouds_clock_holds_back_no_later_sync() {
    let pair = Pair::start().await;
    finished_task(&pair.cloud, "Invented first task").await;
    let ahead = pair
        .sync_through(|_, answer| match answer {
            Ok(Response::BackupManifest(mut manifest)) => {
                manifest.created_at = 9_999_999_999_999;
                Ok(Response::BackupManifest(manifest))
            }
            other => other,
        })
        .await
        .unwrap()
        .expect("a backup");
    assert_eq!(ahead.created_at, "9999999999999");

    // The cloud's clock never reaches that time, so it sends every finished task once more, and
    // the Mac keeps the one it doesn't hold already.
    finished_task(&pair.cloud, "Invented second task").await;
    let caught_up = pair.sync().await;
    let titles: Vec<_> = load_backup(&pair.mac, &caught_up.id)
        .await
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| task.title)
        .collect();
    assert_eq!(titles, ["Invented second task"]);
    // From then on, a sync asks for what changed since the backup stored last.
    finished_task(&pair.cloud, "Invented third task").await;
    let third = pair.sync().await;
    let titles: Vec<_> = load_backup(&pair.mac, &third.id)
        .await
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| task.title)
        .collect();
    assert_eq!(titles, ["Invented third task"]);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_restore_naming_a_task_not_in_the_backup_restores_nothing() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let backup = pair.sync().await;
    let request = Request::RestoreBackup(RestoreBackupRequest {
        backup_id: backup.id.clone(),
        conversation_ids: vec![task.id.clone(), "not-in-the-backup".to_owned()],
        on_changed: OnChanged::KeepBoth,
    });
    let refused = pair
        .mac
        .handler()
        .handle(request, &|_| {})
        .await
        .unwrap_err();
    assert_eq!(refused.code, "invalid-request");
    let contents = load_backup(&pair.mac, &backup.id).await.unwrap();
    assert_eq!(contents.tasks[0].copy, CopyState::None);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_backup_the_mac_cant_record_leaves_no_dated_folder() {
    let pair = Pair::start().await;
    finished_task(&pair.cloud, "Invented cloud task").await;
    // A store failure the code can't tell from a real one.
    let refused = std::process::Command::new("sqlite3")
        .arg(pair.folder.path().join("mac/data/prompting-time.sqlite3"))
        .arg("CREATE TRIGGER refuse BEFORE INSERT ON backups BEGIN SELECT RAISE(ABORT, 'invented store failure'); END;")
        .status_locked()
        .unwrap();
    assert!(refused.success());

    let error = pair.sync_through(|_, answer| answer).await.unwrap_err();
    assert_eq!(error.code, "storage-error");
    let left: Vec<_> = fs::read_dir(pair.backups())
        .map(|entries| entries.map(|entry| entry.unwrap().file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
    pair.shutdown().await;
}

/// Runs `statement` on the database of the host named `name`, as a store failure or a write the
/// code can't time would.
fn sql(pair: &Pair, name: &str, statement: &str) {
    let ran = std::process::Command::new("sqlite3")
        .arg(
            pair.folder
                .path()
                .join(name)
                .join("data/prompting-time.sqlite3"),
        )
        .arg(statement)
        .status_locked()
        .unwrap();
    assert!(ran.success(), "{statement}");
}

#[tokio::test]
async fn a_change_stamped_before_the_last_backup_but_committed_after_it_is_in_the_next_sync() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let first = pair.sync().await;
    // A write stamps `updated_at` before it commits, so one committing after the export read its
    // tasks can carry a stamp before the export's `created_at`.
    let stamped = first.created_at.parse::<i64>().unwrap() - 1_000;
    sql(
        &pair,
        "cloud",
        &format!(
            "UPDATE conversations SET title = 'Invented task, renamed', updated_at = {stamped} \
             WHERE id = '{}'",
            task.id
        ),
    );

    let next = pair.sync().await;
    let titles: Vec<_> = load_backup(&pair.mac, &next.id)
        .await
        .unwrap()
        .tasks
        .into_iter()
        .map(|task| task.title)
        .collect();
    assert_eq!(titles, ["Invented task, renamed"]);
    // The cloud sends it again at the sync after, but the Mac holds it already.
    let again = pair.sync_through(|_, answer| answer).await.unwrap();
    assert_eq!(again, None);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_replace_the_store_cant_finish_leaves_the_copy_it_would_replace_in_place() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let first = pair.sync().await;
    let restored = restore(&pair.mac, &first.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let first_copy = restored.tasks[0].local_id.clone().unwrap();
    finish_turn(&pair.cloud, &task.id, "Invented second question?").await;
    let second = pair.sync().await;

    // The new copy's last insert fails, as any store error partway would.
    sql(
        &pair,
        "mac",
        "CREATE TRIGGER refuse BEFORE INSERT ON restored_conversations \
         BEGIN SELECT RAISE(ABORT, 'invented store failure'); END;",
    );
    let refused = restore(&pair.mac, &second.id, &task.id, OnChanged::Replace)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "storage-error");
    assert!(!load(&pair.mac, &first_copy).await.archived);
    let contents = load_backup(&pair.mac, &second.id).await.unwrap();
    assert_eq!(contents.tasks[0].copy, CopyState::Changed);

    // Archiving the old copy fails once the new one is made: both stay.
    sql(
        &pair,
        "mac",
        "DROP TRIGGER refuse; CREATE TRIGGER refuse BEFORE UPDATE OF status ON conversations \
         WHEN NEW.status = 'archived' BEGIN SELECT RAISE(ABORT, 'invented store failure'); END;",
    );
    let refused = restore(&pair.mac, &second.id, &task.id, OnChanged::Replace)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "storage-error");
    assert!(!load(&pair.mac, &first_copy).await.archived);
    let contents = load_backup(&pair.mac, &second.id).await.unwrap();
    assert_eq!(contents.tasks[0].copy, CopyState::Same);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_replace_while_a_copy_it_would_replace_runs_is_refused_before_a_new_copy_is_made() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let first = pair.sync().await;
    let restored = restore(&pair.mac, &first.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let first_copy = restored.tasks[0].local_id.clone().unwrap();
    finish_turn(&pair.cloud, &task.id, "Invented second question?").await;
    let second = pair.sync().await;
    // A turn on the copy waits for its approval, which nobody gives.
    let submit = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: first_copy.clone(),
        text: "Invented waiting question?".to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: uuid::Uuid::now_v7().to_string(),
    });
    pair.mac.handler().handle(submit, &|_| {}).await.unwrap();

    let refused = restore(&pair.mac, &second.id, &task.id, OnChanged::Replace)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "conversation-busy");
    assert!(!load(&pair.mac, &first_copy).await.archived);
    let contents = load_backup(&pair.mac, &second.id).await.unwrap();
    assert_eq!(contents.tasks[0].copy, CopyState::Changed);
    pair.shutdown().await;
}

/// Syncs the Mac with a cloud that answers with one backup of `task_id`'s rows in `backup` as
/// `alter` changes them, every SHA-256 matching.
async fn sync_altered(
    pair: &Pair,
    backup: &BackupSummary,
    task_id: &str,
    alter: impl FnOnce(&mut serde_json::Value),
) -> BackupSummary {
    let file = backup_folder(&pair.backups(), &backup.id).join(format!("{task_id}.zst"));
    let content = zstd::decode_all(fs::read(&file).unwrap().as_slice()).unwrap();
    let mut content: serde_json::Value = serde_json::from_slice(&content).unwrap();
    alter(&mut content["rows"]);
    let content = serde_json::to_vec(&content).unwrap();
    sync_task(pair, task_id, &content).await
}

/// Syncs the Mac with a cloud whose backup holds the task `task_id` whose file's content is
/// `content`.
async fn sync_task(pair: &Pair, task_id: &str, content: &[u8]) -> BackupSummary {
    let compressed = zstd::encode_all(content, 3).unwrap();
    let manifest = BackupManifest {
        format_version: BACKUP_FORMAT_VERSION,
        id: uuid::Uuid::new_v4().to_string(),
        created_at: 1,
        tasks: vec![BackupTask {
            conversation_id: task_id.to_owned(),
            title: "Invented altered task".to_owned(),
            updated_at: 1,
            content_hash: transfer::sha256(content),
            file: FileManifest {
                name: format!("{task_id}.zst"),
                size: compressed.len() as u64,
                sha256: transfer::sha256(&compressed),
                parts: vec![transfer::sha256(&compressed)],
            },
        }],
    };
    sync_with_cloud(pair.mac.handler(), |request| {
        let answer = match request {
            Request::ExportBackup(_) => Response::BackupManifest(manifest.clone()),
            _ => Response::BackupChunk(BackupChunk {
                bytes: compressed.clone(),
            }),
        };
        async move { Ok(answer) }
    })
    .await
    .unwrap()
    .expect("a backup")
}

/// A restored copy keeps how full the task's context was, as its Claude reported it.
#[tokio::test]
async fn a_restored_copy_keeps_the_tasks_context() {
    let pair = Pair::start_with(|_| {
        "emit(dict(type='assistant', session_id=session, parent_tool_use_id=None, \
         message=dict(id='message-1', model='invented-model', content=[{'type':'text','text':'Hi'}], \
         usage={'input_tokens':12,'cache_read_input_tokens':3000,'output_tokens':50})))\n\
         result(usage={'input_tokens':20,'cache_read_input_tokens':5000,'output_tokens':80}, \
         modelUsage={'invented-model':{'contextWindow':200000}})"
            .to_owned()
    })
    .await;
    let create = Request::CreateConversation(CreateConversationRequest {
        title: "Invented context".to_owned(),
        objective: String::new(),
        constraints: Vec::new(),
        workspace: ConversationWorkspaceRequest::Projectless,
        routing_profile: RoutingProfile::Balanced,
    });
    let task: ConversationSummary = call(&pair.cloud, create).await;
    assert_eq!(task.context, None);
    let submit = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: task.id.clone(),
        text: "Invented question?".to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: uuid::Uuid::now_v7().to_string(),
    });
    pair.cloud.handler().handle(submit, &|_| {}).await.unwrap();
    let task = timeout(WAIT, async {
        loop {
            let task = load(&pair.cloud, &task.id).await;
            if task.context.is_some() && task.rollup_status == Some(RollupStatus::Completed) {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the turn reports its context");
    let turn = Tokens {
        input: 20,
        cache_read: 5_000,
        cache_write: 0,
        output: 80,
    };
    assert_eq!(
        task.context,
        Some(Box::new(ContextTokens {
            used: 3_012,
            window: Some(200_000),
            compacts_at: None,
            last_turn: Some(turn),
            turns_total: turn,
        }))
    );

    let backup = pair.sync().await;
    let restored = restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    let copy = load(&pair.mac, restored.tasks[0].local_id.as_ref().unwrap()).await;
    assert_eq!(copy.context, task.context);
    pair.shutdown().await;
}

#[tokio::test]
async fn a_restored_value_the_mac_cant_read_or_must_not_take_is_refused_as_damaged() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task").await;
    let backup = pair.sync().await;
    let not_json = serde_json::Value::from("this is not JSON");
    let unreadable = [
        (
            "conversations",
            "thinking_preference_json",
            not_json.clone(),
        ),
        ("conversations", "context_budget_json", not_json.clone()),
        // JSON, but not a context budget.
        ("conversations", "context_budget_json", "{}".into()),
        // JSON, but not a context's size and tokens.
        ("conversations", "context_json", "{}".into()),
        // JSON, but not a model for each provider.
        (
            "conversations",
            "model_choices_json",
            r#"{"invented": "opus"}"#.into(),
        ),
        ("provider_runs", "context_budget_json", not_json.clone()),
        ("provider_runs", "thinking_decision_json", not_json.clone()),
        ("provider_runs", "thinking_configuration_json", "[]".into()),
        ("events", "operation_json", not_json.clone()),
        ("approvals", "details_json", not_json.clone()),
        ("provider_runs", "created_at", 1.5.into()),
        ("provider_runs", "status", "invented-status".into()),
        // A column a backup leaves out, such as the cloud's lease on a run, which a copy here
        // would take as its own.
        (
            "provider_runs",
            "dispatch_owner_id",
            "invented-owner".into(),
        ),
        ("messages", "sequence", 7.into()),
        ("messages", "created_at", "yesterday".into()),
    ];
    for (table, column, value) in unreadable {
        let altered = sync_altered(&pair, &backup, &task.id, |rows| {
            rows[table][0][column] = value.clone();
        })
        .await;
        let refused = restore(&pair.mac, &altered.id, &task.id, OnChanged::KeepBoth).await;
        assert_eq!(
            refused.as_ref().err().map(|error| &*error.code),
            Some("damaged"),
            "{table}.{column} = {value}: {refused:?}"
        );
        let list = Request::ListConversations(ListConversationsRequest {
            cursor: None,
            limit: 20,
        });
        let page: ConversationPage = call(&pair.mac, list).await;
        assert!(page.items.is_empty(), "{table}.{column} = {value}");
    }
    // With only a readable value changed, the same rows restore.
    let unaltered = sync_altered(&pair, &backup, &task.id, |rows| {
        rows["conversations"][0]["title"] = "Invented task, retitled".into();
    })
    .await;
    restore(&pair.mac, &unaltered.id, &task.id, OnChanged::KeepBoth)
        .await
        .unwrap();
    pair.shutdown().await;
}

#[tokio::test]
async fn restores_of_one_task_at_once_make_one_copy() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task, restored at once").await;
    let backup = pair.sync().await;
    let restored = || restore(&pair.mac, &backup.id, &task.id, OnChanged::KeepBoth);
    let outcomes = tokio::join!(restored(), restored(), restored(), restored());

    let mut results: Vec<RestoreResult> = [outcomes.0, outcomes.1, outcomes.2, outcomes.3]
        .into_iter()
        .map(|outcome| outcome.unwrap().tasks[0].result)
        .collect();
    results.sort_by_key(|result| *result != RestoreResult::Restored);
    assert_eq!(
        results,
        [
            RestoreResult::Restored,
            RestoreResult::Skipped,
            RestoreResult::Skipped,
            RestoreResult::Skipped
        ]
    );
    let copies = pair
        .mac
        .handler()
        .core()
        .unwrap()
        .store()
        .restored_copies(&task.id)
        .await
        .unwrap();
    assert_eq!(copies.len(), 1);
    pair.shutdown().await;
}

#[tokio::test]
async fn exports_at_once_each_finish_and_the_last_one_is_kept() {
    let pair = Pair::start().await;
    let task = finished_task(&pair.cloud, "Invented task, exported at once").await;
    let export = || async {
        let request = Request::ExportBackup(ExportBackupRequest { since: None });
        pair.cloud.handler().handle(request, &|_| {}).await
    };
    let outcomes = tokio::join!(export(), export(), export());

    let manifests: Vec<BackupManifest> = [outcomes.0, outcomes.1, outcomes.2]
        .into_iter()
        .map(|outcome| outcome.unwrap().try_into().unwrap())
        .collect();
    let exports = pair.folder.path().join("cloud/data/backup-exports");
    let kept: Vec<_> = fs::read_dir(&exports)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    let newest = manifests
        .iter()
        .find(|manifest| manifest.id == kept[0])
        .expect("the export kept is one of those answered");
    let chunk = Request::ReadBackupChunk(ReadBackupChunkRequest {
        backup_id: newest.id.clone(),
        file: newest.tasks[0].file.name.clone(),
        index: 0,
    });
    let chunk: BackupChunk = call(&pair.cloud, chunk).await;
    assert_eq!(
        transfer::sha256(&chunk.bytes),
        newest.tasks[0].file.parts[0]
    );
    assert_eq!(newest.tasks[0].conversation_id, task.id);
    pair.shutdown().await;
}
