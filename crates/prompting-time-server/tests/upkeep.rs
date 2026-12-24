//! The upkeep against a stand-in `pt-cloud`, a script that records each call, reads the database
//! the way a snapshot would see it, and answers as `pt-cloud` does. Nothing calls CoreWeave. Turns
//! run on the stand-in `claude`.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eevee_os::spawn::Spawn;
use prompting_time_api::{
    ABANDONED_AFTER, ApprovalListKind, ApprovalPage, ApprovalResponse, ArchiveConversationRequest,
    ConversationSummary, ConversationWorkspaceRequest, CreateConversationRequest,
    ExportBackupRequest, Host, HostOptions, InstallPluginRequest, InterruptRunRequest,
    LoadApprovalsRequest, LoadConversationRequest, LoadTimelineRequest, MessageRole,
    PluginActionRequest, PluginNameRequest, PluginSource, ProviderId, Request,
    RespondToApprovalRequest, RollupStatus, RoutingProfile, SaveExecutionSettingsRequest,
    SavePluginSettingsRequest, SetExecutionProviderKeyRequest, SubmitMessageRequest, TimelinePage,
};
use prompting_time_core::plugins::PluginProcess;
use prompting_time_server::private_args;
use prompting_time_server::upkeep::{
    Made, REPLACE_AFTER, Successor, Upkeep, Why, listen_for_upgrades, recorded_snapshots,
    request_upgrade, sandbox_started,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use support::executable;

const WAIT: Duration = Duration::from_secs(20);
const CLAUDE: &str = include_str!("../../prompting-time-core/tests/fixtures/claude_stand_in.py");

/// A turn that answers once, then waits for an interrupt or, with `finish-turn` beside it, for that
/// file and then answers again; a prompt with `SECOND-PROMPT` is answered at once.
const TURNS: &str = r#"
if 'SECOND-PROMPT' in json.dumps(prompt):
    assistant([{'type':'text','text':'SECOND-ANSWER'}], mid='m-second')
    result(result='second done')
else:
    assistant([{'type':'text','text':'INVENTED-STARTED'}])
    record('turn-started', True)
    if (root / 'finish-on-file').exists():
        while not (root / 'finish-turn').exists():
            time.sleep(0.01)
        assistant([{'type':'text','text':'INVENTED-FINISHED'}], mid='message-2')
        result(result='done')
    else:
        wait_for_interrupt()
"#;

/// A turn that asks to write a file, and answers once that's answered.
const APPROVAL_TURN: &str = "
permission()
answer_to('request-1')
assistant([{'type':'text','text':'INVENTED-APPROVED'}])
result()";

/// `pt-cloud` with the folder it works in as its first argument. Each call appends
/// `{"args", "key"}` to `calls`. With a `gate` file, `snapshot` writes `running`, waits for `go`,
/// and records in `seen` the log's size as it started and the conversations the database held as it
/// finished. `replace` reports its snapshot, `replacement-<n>`, in its `--snapshot-file`, then fails
/// as long as `failures` holds a number above the replacements so far, and otherwise copies `data`
/// to `snapshot-<n>`, as the snapshot the successor restores, and reports the successor in its
/// `--successor-file`; with a `hang` file it reports it, writes its `pid`, and waits to be killed;
/// with a `usage` file it fails as `pt-cloud` refuses its options, printing its usage after the
/// reason. `delete` and `snapshot-delete` answer as `pt-cloud` does.
const STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, shutil, sqlite3, sys, time
folder, args = sys.argv[1], sys.argv[2:]
def path(name): return os.path.join(folder, name)
with open(path("calls"), "a") as calls:
    calls.write(json.dumps({"args": args, "key": os.environ.get("WANDB_API_KEY")}) + "\n")
with open(path("calls")) as calls:
    count = sum(1 for line in calls if json.loads(line)["args"][0] == args[0])
database = path("data/prompting-time.sqlite3")
if args[0] == "snapshot":
    if os.path.exists(path("gate")):
        log = os.path.getsize(database + "-wal")
        open(path("running"), "w").close()
        while not os.path.exists(path("go")):
            time.sleep(0.01)
        held = sqlite3.connect(database).execute("SELECT count(*) FROM conversations").fetchone()[0]
        with open(path("seen"), "w") as seen:
            json.dump({"log": log, "conversations": held}, seen)
    print(json.dumps({"snapshot_id": f"snapshot-{count}"}))
elif args[0] == "replace":
    report = args[args.index("--successor-file") + 1]
    if os.path.exists(path("usage")):
        sys.stderr.write("pt-cloud: --image needs a value\nusage: pt-cloud deploy --image REF\n       pt-cloud delete --sandbox ID\n")
        sys.exit(2)
    open(args[args.index("--snapshot-file") + 1], "w").write(f"replacement-{count}\n")
    if os.path.exists(path("hang")):
        open(report, "w").write(f"successor-{count}\n")
        open(path("pid"), "w").write(str(os.getpid()))
        time.sleep(600)
    failures = int(open(path("failures")).read()) if os.path.exists(path("failures")) else 0
    if count <= failures:
        open(path(f"failed-{count}"), "w").close()
        sys.stderr.write("pt-cloud: quota exceeded\n")
        sys.exit(1)
    shutil.copytree(path("data"), path(f"snapshot-{count}"))
    open(report, "w").write(f"successor-{count}\n")
    print(json.dumps({"sandbox_id": f"successor-{count}", "url": "https://successor.test"}))
elif args[0] in ("delete", "snapshot-delete"):
    print(json.dumps({"deleted": args[2]}))
"#;

/// `pt-cloud snapshot-delete` alone, with the folder it works in as its first argument: it adds
/// each snapshot it's asked to delete to `deletes`, and fails for those `refuse` names; else it
/// answers as `pt-cloud` does, which deletes a snapshot CoreWeave says is gone already.
const DELETE_STAND_IN: &str = r#"#!/bin/sh
[ "$2 $3" = "snapshot-delete --snapshot" ] || exit 2
echo "$4" >> "$1/deletes"
if grep -qxF "$4" "$1/refuse" 2>/dev/null; then
  echo "pt-cloud: CoreWeave is unavailable" >&2
  exit 1
fi
printf '{"deleted":"%s"}\n' "$4"
"#;

struct Instance {
    folder: TempDir,
    host: Arc<Host>,
}

impl Instance {
    async fn start() -> Self {
        Self::with_turns(None, 5).await
    }

    /// An instance whose `claude` runs `turn` after Claude's stand-in, with `max_root_runs`.
    async fn with_turns(turn: Option<&str>, max_root_runs: usize) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let stand_in = folder.path().join("pt-cloud");
        executable(&stand_in, STAND_IN);
        if let Some(turn) = turn {
            let claude = folder.path().join("cli/claude");
            executable(&claude, &format!("{CLAUDE}\n{turn}\n"));
        }
        let host = Arc::new(host(&folder.path().join("data"), folder.path(), max_root_runs).await);
        Self { folder, host }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// The upkeep of sandbox `sandbox-old`, replaced at `replace_at`, checking every `every`.
    fn upkeep(&self, replace_at: SystemTime, every: Duration) -> Upkeep {
        Upkeep {
            program: self.path("pt-cloud").into(),
            args: vec![self.folder.path().into()],
            forge_key: Some("invented-forge-key".to_owned()),
            sandbox_id: "sandbox-old".to_owned(),
            image: Some("example/server:1".to_owned()),
            sandbox: ["--tag", "example", "--port", "8443", "--data", "/data"]
                .map(str::to_owned)
                .to_vec(),
            replace_at,
            every,
            turns_wait: WAIT,
            slack: None,
            data: self.path("data"),
            restored_from: None,
        }
    }

    /// Each call, without `replace`'s `--snapshot-file` and `--successor-file`, which name
    /// temporary files.
    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.path("calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let mut call: Value = serde_json::from_str(line).unwrap();
                let args = call["args"].as_array_mut().unwrap();
                for flag in ["--snapshot-file", "--successor-file"] {
                    if let Some(at) = args.iter().position(|arg| arg == flag) {
                        args.drain(at..at + 2);
                    }
                }
                call
            })
            .collect()
    }

    /// Creates a conversation through the handler, as a client's request would.
    fn create(&self, title: &str) -> JoinHandle<()> {
        let host = Arc::clone(&self.host);
        let request = Request::CreateConversation(CreateConversationRequest {
            title: title.to_owned(),
            objective: String::new(),
            constraints: Vec::new(),
            workspace: ConversationWorkspaceRequest::Projectless,
            routing_profile: RoutingProfile::Balanced,
        });
        tokio::spawn(async move {
            host.handler().handle(request, &|_| {}).await.unwrap();
        })
    }

    async fn appears(&self, name: &str) {
        let file = self.path(name);
        tokio::time::timeout(WAIT, async {
            while !file.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{name} never appeared"));
    }
}

async fn host(data: &Path, folder: &Path, max_root_runs: usize) -> Host {
    Host::start(HostOptions {
        data_dir: data.to_owned(),
        plugin_state_dir: Some(folder.join("state")),
        plugin_cache_dir: Some(folder.join("cache")),
        withheld_variables: &[],
        plugin_users: false,
        forge_key_file: None,
        storage_helper: None,
        max_root_runs,
        codex_signed_in: Some(false),
        cli_dir: Some(folder.join("cli")),
        claude_health: None,
        sandboxes: None,
        cli_home: None,
        forge: None,
    })
    .await
}

async fn handle(host: &Host, request: Request) -> prompting_time_api::Response {
    host.handler().handle(request, &|_| {}).await.unwrap()
}

/// A new conversation, with `text` submitted to Claude.
async fn submitted(host: &Host, text: &str, command_id: &str) -> String {
    let conversation: ConversationSummary = handle(
        host,
        Request::CreateConversation(CreateConversationRequest {
            title: "Invented chat".to_owned(),
            objective: String::new(),
            constraints: Vec::new(),
            workspace: ConversationWorkspaceRequest::Projectless,
            routing_profile: RoutingProfile::Balanced,
        }),
    )
    .await
    .try_into()
    .unwrap();
    handle(
        host,
        Request::SubmitMessage(SubmitMessageRequest {
            context_budget: None,
            thinking: None,
            conversation_id: conversation.id.clone(),
            text: text.to_owned(),
            provider_override: Some(ProviderId::Claude),
            command_id: command_id.to_owned(),
        }),
    )
    .await;
    conversation.id
}

/// Waits until `host` refuses requests changing a conversation because it's replacing itself, or,
/// with `refused` false, until it takes them again. The request it asks with names no
/// conversation, so it changes nothing when it runs.
async fn writes_refused(host: &Host, refused: bool) {
    let request = || {
        Request::ArchiveConversation(ArchiveConversationRequest {
            conversation_id: "invented".to_owned(),
        })
    };
    let answered = tokio::time::timeout(WAIT, async {
        loop {
            let answer = host.handler().handle(request(), &|_| {}).await;
            if (answer.unwrap_err().code == "cloud-restarting") == refused {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let never = if refused { "refused" } else { "taken again" };
    answered
        .await
        .unwrap_or_else(|_| panic!("writes were never {never}"));
}

async fn status(host: &Host, conversation_id: &str) -> Option<RollupStatus> {
    let summary: ConversationSummary = handle(
        host,
        Request::LoadConversation(LoadConversationRequest {
            conversation_id: conversation_id.to_owned(),
        }),
    )
    .await
    .try_into()
    .unwrap();
    summary.rollup_status
}

async fn answers(host: &Host, conversation_id: &str) -> Vec<String> {
    let page: TimelinePage = handle(
        host,
        Request::LoadTimeline(LoadTimelineRequest {
            conversation_id: conversation_id.to_owned(),
            cursor: None,
            limit: 50,
        }),
    )
    .await
    .try_into()
    .unwrap();
    page.items
        .into_iter()
        .filter(|item| item.role == Some(MessageRole::Assistant))
        .map(|item| item.content)
        .collect()
}

fn replace_args(image: &str) -> Value {
    json!([
        "replace",
        "--from",
        "sandbox-old",
        "--image",
        image,
        "--tag",
        "example",
        "--port",
        "8443",
        "--data",
        "/data"
    ])
}

#[tokio::test]
async fn a_snapshot_checkpoints_first_and_holds_writes_until_it_finishes() {
    let instance = Instance::start().await;
    instance.create("before").await.unwrap();
    let log = instance.path("data/prompting-time.sqlite3-wal");
    assert!(
        fs::metadata(&log).unwrap().len() > 0,
        "the write is in the log"
    );
    fs::write(instance.path("gate"), "").unwrap();
    let upkeep = instance.upkeep(SystemTime::now() + Duration::from_secs(3600), WAIT);

    let snapshot = upkeep.snapshot(&instance.host, None);
    let during = async {
        instance.appears("running").await;
        let held = instance.create("during");
        // Time enough for an unheld create to land, which `seen` would show.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!held.is_finished());
        fs::write(instance.path("go"), "").unwrap();
        tokio::time::timeout(WAIT, held).await.unwrap().unwrap();
    };
    let (snapshot, ()) = tokio::join!(snapshot, during);

    assert_eq!(snapshot.unwrap().unwrap().id, "snapshot-1");
    let seen: Value = serde_json::from_slice(&fs::read(instance.path("seen")).unwrap()).unwrap();
    assert_eq!(seen, json!({"log": 0, "conversations": 1}));
    assert_eq!(
        instance.calls(),
        [json!({"args": ["snapshot", "--sandbox", "sandbox-old"], "key": "invented-forge-key"})]
    );
    instance.host.shutdown().await;
}

#[tokio::test]
async fn an_hourly_snapshot_is_skipped_when_nothing_changed_and_taken_after_a_write() {
    let instance = Instance::start().await;
    instance.create("before").await.unwrap();
    let upkeep = instance.upkeep(SystemTime::now() + Duration::from_secs(3600), WAIT);

    let first = upkeep
        .snapshot(&instance.host, None)
        .await
        .unwrap()
        .unwrap();
    let fingerprint = first.fingerprint.expect("the walk read the data folder");
    // The record of the snapshot just taken, the checkpoint, and a plugin's cache change nothing a
    // snapshot needs.
    fs::create_dir_all(instance.path("cache/fixture-agent")).unwrap();
    fs::write(instance.path("cache/fixture-agent/checkout"), "invented").unwrap();
    let idle = upkeep.snapshot(&instance.host, Some(fingerprint)).await;
    assert!(idle.unwrap().is_none());
    instance.create("after").await.unwrap();
    let after = upkeep.snapshot(&instance.host, Some(fingerprint)).await;

    assert_eq!(after.unwrap().unwrap().id, "snapshot-2");
    assert_eq!(instance.calls().len(), 2, "{:?}", instance.calls());
    instance.host.shutdown().await;
}

#[tokio::test]
async fn idle_hours_take_no_snapshot_and_the_replacement_still_takes_its_own() {
    let instance = Instance::start().await;
    instance.create("before").await.unwrap();
    let every = Duration::from_millis(200);
    // Due 3 seconds in, after the first snapshot and the idle periods that follow it.
    let upkeep = instance.upkeep(SystemTime::now() + 15 * every, every);
    let (_upgrades, received) = mpsc::channel(1);

    let replaced = tokio::time::timeout(WAIT, upkeep.run(&instance.host, received))
        .await
        .unwrap();

    let calls: Vec<Value> = instance
        .calls()
        .into_iter()
        .map(|call| call["args"].clone())
        .collect();
    assert_eq!(
        calls,
        [
            json!(["snapshot", "--sandbox", "sandbox-old"]),
            replace_args("example/server:1")
        ]
    );
    drop(replaced);
    instance.host.shutdown().await;
}

#[tokio::test]
async fn each_hour_removes_the_plugin_uploads_a_day_without_a_part_before_its_snapshot() {
    let instance = Instance::start().await;
    let staging = instance.host.handler().plugins().unwrap().staging_dir();
    let (abandoned, sending) = (
        staging.join("upload-abandoned"),
        staging.join("upload-sending"),
    );
    for upload in [&abandoned, &sending] {
        fs::create_dir_all(upload).unwrap();
        fs::write(upload.join("part"), "invented part").unwrap();
    }
    let day_ago = SystemTime::now() - ABANDONED_AFTER;
    fs::File::open(&abandoned)
        .unwrap()
        .set_modified(day_ago)
        .unwrap();
    let upkeep = instance.upkeep(
        SystemTime::now() + Duration::from_secs(3600),
        Duration::from_millis(200),
    );
    let (_upgrades, received) = mpsc::channel(1);

    let running = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.run(&host, received).await }
    });
    instance.appears("calls").await;
    running.abort();

    assert!(!abandoned.exists());
    assert!(sending.join("part").exists());
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_failed_replacement_keeps_the_instance_snapshots_it_and_tries_again_next_period() {
    let instance = Instance::start().await;
    fs::write(instance.path("failures"), "1").unwrap();
    let upkeep = instance.upkeep(UNIX_EPOCH, Duration::from_secs(2));
    let (_upgrades, received) = mpsc::channel(1);

    let running = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.run(&host, received).await }
    });
    instance.appears("failed-1").await;
    // Writes resume between the failure and the next try, two seconds after the snapshot that
    // follows it, which refuses a create that comes too late.
    tokio::time::timeout(WAIT, async {
        writes_refused(&instance.host, false).await;
        instance.create("between").await
    })
    .await
    .expect("a write after a failed replacement lands")
    .unwrap();
    let replaced = tokio::time::timeout(WAIT, running).await.unwrap().unwrap();

    assert_eq!(
        replaced.successor,
        Successor {
            sandbox_id: "successor-2".to_owned(),
            url: "https://successor.test".to_owned()
        }
    );
    // The hourly snapshot keeps going between the attempts.
    let calls: Vec<Value> = instance
        .calls()
        .into_iter()
        .map(|call| call["args"].clone())
        .collect();
    assert_eq!(
        calls,
        [
            replace_args("example/server:1"),
            json!(["snapshot", "--sandbox", "sandbox-old"]),
            replace_args("example/server:1")
        ]
    );
    // A replaced instance refuses writes until it exits.
    writes_refused(&instance.host, true).await;
    instance.host.shutdown().await;
}

/// Installs a plugin from a folder, whose start command adds a line to `starts` and runs on, and
/// waits until it runs.
async fn install_plugin(instance: &Instance) {
    let plugin = instance.path("plugin");
    fs::create_dir_all(plugin.join("bin")).unwrap();
    fs::write(
        plugin.join("prompting-time-plugin.json"),
        json!({
            "manifest_version": 1,
            "name": "fixture-agent",
            "title": "Fixture agent",
            "version": "0.1.0",
            "description": "An invented background agent.",
            "start": ["bin/run"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 },
            "settings": "settings.json",
            "actions": []
        })
        .to_string(),
    )
    .unwrap();
    fs::write(plugin.join("settings.json"), "{}").unwrap();
    let run = plugin.join("bin/run");
    // Each start adds a line to `starts`; pt-cloud's stand-in reads whether one runs as it replaces.
    executable(
        &run,
        &format!(
            "#!/bin/sh
echo started >> '{}'
exec sleep 600
",
            instance.path("starts").display()
        ),
    );
    let install = Request::InstallPlugin(InstallPluginRequest {
        source: PluginSource::Folder {
            path: plugin.display().to_string(),
        },
        access: None,
    });
    instance
        .host
        .handler()
        .handle(install, &|_| {})
        .await
        .unwrap();
    instance.appears("starts").await;
    assert!(plugin_runs(&instance.host).await);
}

#[tokio::test]
async fn a_replacement_stops_the_plugins_and_a_failed_one_starts_them_again() {
    let instance = Instance::start().await;
    install_plugin(&instance).await;
    let starts = || {
        fs::read_to_string(instance.path("starts"))
            .unwrap_or_default()
            .lines()
            .count()
    };

    fs::write(instance.path("failures"), "1").unwrap();
    let upkeep = instance.upkeep(UNIX_EPOCH, Duration::from_secs(2));
    assert!(
        upkeep
            .replace(&instance.host, "example/server:2")
            .await
            .is_err()
    );
    assert!(
        plugin_runs(&instance.host).await,
        "a failed replacement starts it again"
    );
    tokio::time::timeout(WAIT, async {
        while starts() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the plugin started again");

    upkeep
        .replace(&instance.host, "example/server:2")
        .await
        .unwrap();
    assert!(
        !plugin_runs(&instance.host).await,
        "the successor runs its own"
    );
    assert_eq!(starts(), 2);
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_replacement_adds_the_private_egress_hosts_in_the_data_folder() {
    let instance = Instance::start().await;
    let data = instance.path("data");
    private_args::write(&data, "# Invented.\n--egress example.slack.com\n").unwrap();
    let upkeep = instance.upkeep(UNIX_EPOCH, Duration::from_secs(2));
    upkeep
        .replace(&instance.host, "example/server:2")
        .await
        .unwrap();
    let mut expected = replace_args("example/server:2");
    let args = expected.as_array_mut().unwrap();
    args.extend([json!("--egress"), json!("example.slack.com")]);
    assert_eq!(instance.calls().last().unwrap()["args"], expected);
    instance.host.shutdown().await;

    // A copy it can't take refuses the replacement before anything stops.
    let instance = Instance::start().await;
    let data = instance.path("data");
    fs::create_dir_all(data.join("deploy")).unwrap();
    fs::write(data.join(private_args::FILE), "--secret EXAMPLE\n").unwrap();
    let upkeep = instance.upkeep(UNIX_EPOCH, Duration::from_secs(2));
    let refused = upkeep.replace(&instance.host, "example/server:2").await;
    assert!(refused.is_err_and(|error| error.starts_with(private_args::FILE)));
    assert!(instance.calls().is_empty());
    instance.host.shutdown().await;
}

async fn plugin_runs(host: &Host) -> bool {
    let plugins = host.handler().plugins().unwrap().list().await;
    matches!(plugins[0].process, PluginProcess::Started { .. })
}

#[tokio::test]
async fn upgrade_replaces_the_instance_with_the_image_it_names() {
    let instance = Instance::start().await;
    fs::write(instance.path("failures"), "1").unwrap();
    let socket = instance.path("upgrade/upgrade.sock");
    let upgrades = listen_for_upgrades(&socket).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&socket), 0o600, "only this user may ask");
    assert_eq!(
        mode(&instance.path("upgrade")),
        0o700,
        "nor reach it while it's bound"
    );
    let upkeep = instance.upkeep(SystemTime::now() + Duration::from_secs(3600), WAIT);
    let running = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.run(&host, upgrades).await }
    });

    assert_eq!(
        request_upgrade(&socket, "example/server:2").await,
        Err("pt-cloud replace failed: quota exceeded".to_owned())
    );
    assert!(
        !running.is_finished(),
        "a failed upgrade keeps the instance"
    );
    let successor = request_upgrade(&socket, "example/server:2").await.unwrap();

    assert_eq!(successor.sandbox_id, "successor-2");
    let replaced = tokio::time::timeout(WAIT, running).await.unwrap().unwrap();
    assert_eq!(replaced.successor, successor);
    assert!(
        instance
            .calls()
            .iter()
            .all(|call| call["args"] == replace_args("example/server:2"))
    );
    instance.host.shutdown().await;
}

#[test]
fn a_sandbox_keeps_its_start_across_restarts_and_a_successor_starts_its_own() {
    let folder = tempfile::tempdir().unwrap();
    let started = sandbox_started(folder.path(), "sandbox-old");
    assert_eq!(
        sandbox_started(folder.path(), "sandbox-old"),
        seconds(started)
    );
    let successor = sandbox_started(folder.path(), "sandbox-new");
    assert!(successor >= seconds(started));
    assert_eq!(
        sandbox_started(folder.path(), "sandbox-new"),
        seconds(successor)
    );
    assert!(Path::new(&folder.path().join("sandbox-started.json")).is_file());
}

/// A recorded start that's ahead of now, or past what `SystemTime` holds, can't be trusted, so the
/// instance is due for replacement at once rather than running past CoreWeave's 30 days.
#[test]
fn a_recorded_start_ahead_of_now_makes_the_replacement_due() {
    let folder = tempfile::tempdir().unwrap();
    for started in [u64::MAX, i64::MAX as u64, 3_000_000_000_000] {
        fs::write(
            folder.path().join("sandbox-started.json"),
            json!({"sandbox_id": "sandbox-old", "started": started}).to_string(),
        )
        .unwrap();
        let replace_at = sandbox_started(folder.path(), "sandbox-old") + REPLACE_AFTER;
        assert!(replace_at <= SystemTime::now(), "{started}");
    }
}

/// The upgrade socket's folder sits where only the server writes, as /run/prompting-time is: in a
/// shared folder, as /tmp is, a plugin's user could make it first and turn `upgrade` off.
#[tokio::test]
async fn the_upgrade_socket_s_folder_sits_where_only_the_server_writes() {
    let root = tempfile::tempdir().unwrap();
    let shared = root.path().join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
    let refused = listen_for_upgrades(&shared.join("prompting-time-server/upgrade.sock"))
        .expect_err("a socket folder in a shared folder is refused");
    assert!(
        refused.to_string().contains("only this user can write"),
        "{refused}"
    );
    assert!(!shared.join("prompting-time-server").exists());

    let socket = root.path().join("run/prompting-time/upgrade/upgrade.sock");
    let _upgrades = listen_for_upgrades(&socket).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(socket.parent().unwrap()), 0o700);
    assert_eq!(mode(&socket), 0o600);
}

#[tokio::test]
async fn an_upgrade_line_too_long_or_not_text_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("upgrade/upgrade.sock");
    let _upgrades = listen_for_upgrades(&socket).unwrap();
    let long = format!("registry.example/invented:{}", "i".repeat(5000));
    let asked = |image: String| {
        let socket = socket.clone();
        async move {
            tokio::time::timeout(WAIT, request_upgrade(&socket, &image))
                .await
                .expect("the server never answered")
        }
    };
    assert_eq!(
        asked(long).await,
        Err("the image is longer than 4095 bytes".to_owned())
    );
    // A two-byte character across the 4096th byte.
    let split = format!("{}é", "i".repeat(4094));
    assert_eq!(
        asked(split).await,
        Err("the image is longer than 4095 bytes".to_owned())
    );
    let mut stream = UnixStream::connect(&socket).await.unwrap();
    stream.write_all(b"registry.example/\xff\n").await.unwrap();
    let mut answer = String::new();
    tokio::time::timeout(WAIT, stream.read_to_string(&mut answer))
        .await
        .expect("the server never answered")
        .unwrap();
    assert_eq!(answer, "error: the image isn't UTF-8 text\n");
}

/// `time` to the whole second, as the record keeps it.
fn seconds(time: SystemTime) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(time.duration_since(UNIX_EPOCH).unwrap().as_secs())
}

#[tokio::test]
async fn a_replacement_lets_a_running_turn_finish_before_the_snapshot() {
    let instance = Instance::with_turns(Some(TURNS), 5).await;
    fs::write(instance.path("cli/finish-on-file"), "").unwrap();
    let conversation = submitted(
        &instance.host,
        "Hello?",
        "019b0000-0000-7000-8000-000000000001",
    )
    .await;
    instance.appears("cli/turn-started").await;
    let upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    let replacing = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.replace(&host, "example/server:2").await }
    });
    // Time enough for the snapshot to be taken, were the replacement not waiting for the turn.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !replacing.is_finished(),
        "the replacement waits for the turn"
    );
    fs::write(instance.path("cli/finish-turn"), "").unwrap();
    let replaced = tokio::time::timeout(WAIT, replacing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(replaced.successor.sandbox_id, "successor-1");

    let successor = host(&instance.path("snapshot-1"), instance.folder.path(), 5).await;
    assert_eq!(
        status(&successor, &conversation).await,
        Some(RollupStatus::Completed)
    );
    assert_eq!(
        answers(&successor, &conversation).await,
        ["INVENTED-STARTED", "INVENTED-FINISHED"]
    );
    successor.shutdown().await;
    drop(replaced);
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_replacement_interrupts_the_turns_still_running_or_queued_when_its_wait_ends() {
    let instance = Instance::with_turns(Some(TURNS), 1).await;
    let running = submitted(
        &instance.host,
        "Hello?",
        "019b0000-0000-7000-8000-000000000001",
    )
    .await;
    instance.appears("cli/turn-started").await;
    let queued = submitted(
        &instance.host,
        "SECOND-PROMPT",
        "019b0000-0000-7000-8000-000000000002",
    )
    .await;
    let mut upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    upkeep.turns_wait = Duration::from_millis(100);
    let replaced = upkeep
        .replace(&instance.host, "example/server:2")
        .await
        .unwrap();

    // The snapshot records both as interrupted, so the successor shows them so at once, and the
    // queued one never reached the agent.
    let successor = host(&instance.path("snapshot-1"), instance.folder.path(), 1).await;
    for conversation in [&running, &queued] {
        assert_eq!(
            status(&successor, conversation).await,
            Some(RollupStatus::Interrupted)
        );
    }
    assert!(answers(&successor, &queued).await.is_empty());
    let prompts = fs::read_to_string(instance.path("cli/prompts")).unwrap();
    assert!(!prompts.contains("SECOND-PROMPT"), "{prompts}");
    successor.shutdown().await;
    drop(replaced);
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_replacement_whose_pt_cloud_is_killed_deletes_the_successor_it_reported() {
    let instance = Instance::start().await;
    fs::write(instance.path("hang"), "").unwrap();
    let upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    let replacing = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.replace(&host, "example/server:2").await }
    });
    instance.appears("pid").await;
    let pid = fs::read_to_string(instance.path("pid")).unwrap();
    let killed = std::process::Command::new("kill")
        .args(["-9", pid.trim()])
        .status_locked()
        .unwrap();
    assert!(killed.success());
    let replaced = tokio::time::timeout(WAIT, replacing)
        .await
        .unwrap()
        .unwrap();

    assert!(replaced.is_err(), "the killed replacement succeeded");
    let calls = instance.calls();
    assert_eq!(calls[0]["args"], replace_args("example/server:2"));
    assert_eq!(
        calls[1..],
        [json!({"args": ["delete", "--sandbox", "successor-1"], "key": "invented-forge-key"})]
    );
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_replacement_refuses_writes_at_once_and_a_failed_one_takes_them_again() {
    let instance = Instance::with_turns(Some(TURNS), 5).await;
    fs::write(instance.path("cli/finish-on-file"), "").unwrap();
    fs::write(instance.path("failures"), "1").unwrap();
    submitted(
        &instance.host,
        "Hello?",
        "019b0000-0000-7000-8000-000000000001",
    )
    .await;
    instance.appears("cli/turn-started").await;
    let upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    let replacing = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.replace(&host, "example/server:2").await }
    });

    // While it waits for the turn, as through the rest of the replacement.
    writes_refused(&instance.host, true).await;
    fs::write(instance.path("cli/finish-turn"), "").unwrap();
    let replaced = tokio::time::timeout(WAIT, replacing)
        .await
        .unwrap()
        .unwrap();
    assert!(replaced.is_err(), "the replacement succeeded");
    writes_refused(&instance.host, false).await;
    instance.create("after").await.unwrap();
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_replacement_waiting_for_turns_takes_an_approval_but_refuses_a_new_message() {
    let instance = Instance::with_turns(Some(APPROVAL_TURN), 5).await;
    let conversation = submitted(
        &instance.host,
        "Hello?",
        "019b0000-0000-7000-8000-000000000001",
    )
    .await;
    let approval_id = tokio::time::timeout(WAIT, async {
        loop {
            let pending: ApprovalPage = handle(
                &instance.host,
                Request::LoadApprovals(LoadApprovalsRequest {
                    conversation_id: conversation.clone(),
                    cursor: None,
                    limit: 10,
                    kind: ApprovalListKind::Pending,
                }),
            )
            .await
            .try_into()
            .unwrap();
            if let Some(approval) = pending.items.into_iter().next() {
                return approval.id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the turn never asked");
    let upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    let replacing = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.replace(&host, "example/server:2").await }
    });
    writes_refused(&instance.host, true).await;

    let message = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: conversation.clone(),
        text: "And another?".to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: "019b0000-0000-7000-8000-000000000002".to_owned(),
    });
    let refused = instance.host.handler().handle(message, &|_| {}).await;
    assert_eq!(refused.unwrap_err().code, "cloud-restarting");
    handle(
        &instance.host,
        Request::RespondToApproval(RespondToApprovalRequest {
            approval_id,
            response: ApprovalResponse::Approved,
        }),
    )
    .await;
    let replaced = tokio::time::timeout(WAIT, replacing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // Once writes are held, an interrupt is refused too.
    let interrupt = Request::InterruptRun(InterruptRunRequest {
        conversation_id: conversation.clone(),
        run_id: "invented".to_owned(),
    });
    let refused = instance.host.handler().handle(interrupt, &|_| {}).await;
    assert_eq!(refused.unwrap_err().code, "cloud-restarting");

    let successor = host(&instance.path("snapshot-1"), instance.folder.path(), 5).await;
    assert_eq!(
        status(&successor, &conversation).await,
        Some(RollupStatus::Completed)
    );
    assert_eq!(
        answers(&successor, &conversation).await,
        ["INVENTED-APPROVED"]
    );
    successor.shutdown().await;
    drop(replaced);
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_plugin_started_during_the_turn_wait_stops_and_held_writes_refuse_plugin_changes() {
    let instance = Instance::with_turns(Some(TURNS), 5).await;
    fs::write(instance.path("cli/finish-on-file"), "").unwrap();
    install_plugin(&instance).await;
    let plugin = || PluginNameRequest {
        plugin: "fixture-agent".to_owned(),
    };
    handle(&instance.host, Request::StopPlugin(plugin())).await;
    submitted(
        &instance.host,
        "Hello?",
        "019b0000-0000-7000-8000-000000000001",
    )
    .await;
    instance.appears("cli/turn-started").await;
    let upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    let replacing = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.replace(&host, "example/server:2").await }
    });
    writes_refused(&instance.host, true).await;

    // While it waits for turns, a plugin still starts, and lands before the snapshot.
    handle(&instance.host, Request::StartPlugin(plugin())).await;
    assert!(plugin_runs(&instance.host).await);
    fs::write(instance.path("cli/finish-turn"), "").unwrap();
    let replaced = tokio::time::timeout(WAIT, replacing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        !plugin_runs(&instance.host).await,
        "the plugin runs beside the successor's copy"
    );

    // Once writes are held, whatever would change the data folder after the snapshot is refused.
    let changes = [
        Request::StartPlugin(plugin()),
        Request::InstallPlugin(InstallPluginRequest {
            source: PluginSource::Folder {
                path: instance.path("plugin").display().to_string(),
            },
            access: None,
        }),
        Request::SavePluginSettings(SavePluginSettingsRequest {
            plugin: "fixture-agent".to_owned(),
            values: "{}".to_owned(),
        }),
        Request::PluginRequest(PluginActionRequest {
            plugin: "fixture-agent".to_owned(),
            action: "status".to_owned(),
            args: Vec::new(),
            confirmed_fingerprint: None,
        }),
        Request::SaveExecutionSettings(SaveExecutionSettingsRequest {
            changes: Vec::new(),
        }),
        Request::SetExecutionProviderKey(SetExecutionProviderKeyRequest {
            provider: "coreweave".to_owned(),
            key: "invented-key".to_owned(),
        }),
        Request::ExportBackup(ExportBackupRequest { since: None }),
    ];
    for request in changes {
        let name = format!("{request:?}");
        let refused = instance.host.handler().handle(request, &|_| {}).await;
        assert_eq!(
            refused.map(drop).unwrap_err().code,
            "cloud-restarting",
            "{name}"
        );
    }
    assert!(!plugin_runs(&instance.host).await);
    drop(replaced);
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_failed_replacement_that_runs_past_a_period_tries_again_a_period_after_it_ends() {
    let instance = Instance::start().await;
    fs::write(instance.path("failures"), "3").unwrap();
    // The snapshot after the first failure waits for `go`, past two periods.
    fs::write(instance.path("gate"), "").unwrap();
    let every = Duration::from_millis(400);
    let upkeep = instance.upkeep(UNIX_EPOCH, every);
    let (_upgrades, received) = mpsc::channel(1);
    let running = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.run(&host, received).await }
    });
    let when = |name: &'static str| {
        let instance = &instance;
        async move {
            instance.appears(name).await;
            std::time::Instant::now()
        }
    };

    when("running").await;
    tokio::time::sleep(every * 2).await;
    fs::remove_file(instance.path("gate")).unwrap();
    let released = std::time::Instant::now();
    fs::write(instance.path("go"), "").unwrap();
    let second = when("failed-2").await;
    let third = when("failed-3").await;
    assert!(second - released >= every, "{:?}", second - released);
    assert!(third - second >= every, "{:?}", third - second);
    tokio::time::timeout(WAIT, running).await.unwrap().unwrap();
    instance.host.shutdown().await;
}

#[tokio::test]
async fn an_image_that_cant_be_a_reference_is_refused_before_the_replacement_stops_anything() {
    let instance = Instance::with_turns(Some(TURNS), 5).await;
    let conversation = submitted(
        &instance.host,
        "Hello?",
        "019b0000-0000-7000-8000-000000000001",
    )
    .await;
    instance.appears("cli/turn-started").await;
    let mut upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    upkeep.turns_wait = Duration::from_millis(100);
    for image in ["", "  ", "example/server:2 latest"] {
        assert_eq!(
            upkeep.replace(&instance.host, image).await.map(drop),
            Err(format!("{image:?} isn't an image reference"))
        );
    }
    // Asked over the socket, a line break would end the image early, so it's refused before.
    let socket = instance.path("upgrade/upgrade.sock");
    let upgrades = listen_for_upgrades(&socket).unwrap();
    let _running = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.run(&host, upgrades).await }
    });
    for image in ["", "example/server:2\nexample/server:3"] {
        let answer = tokio::time::timeout(WAIT, request_upgrade(&socket, image))
            .await
            .expect("the server never answered");
        assert_eq!(answer, Err(format!("{image:?} isn't an image reference")));
    }

    assert!(instance.calls().is_empty());
    assert_eq!(
        status(&instance.host, &conversation).await,
        Some(RollupStatus::Active),
        "the turn was interrupted"
    );
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_failed_pt_cloud_is_reported_by_its_reason_not_the_usage_after_it() {
    let instance = Instance::start().await;
    fs::write(instance.path("usage"), "").unwrap();
    let upkeep = instance.upkeep(UNIX_EPOCH, WAIT);
    assert_eq!(
        upkeep
            .replace(&instance.host, "example/server:2")
            .await
            .map(drop),
        Err("pt-cloud replace failed: --image needs a value".to_owned())
    );
    instance.host.shutdown().await;
}

const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// `count` hourly snapshots, `old-0` taken at `newest` and each next an hour before, oldest first,
/// as the record keeps them.
fn hourly(count: u64, newest: u64) -> Vec<Made> {
    (0..count)
        .rev()
        .map(|hour| Made {
            id: format!("old-{hour}"),
            taken: newest - hour * HOUR,
            why: Why::Hourly,
        })
        .collect()
}

fn record(data: &Path, snapshots: &[Made]) {
    fs::create_dir_all(data).unwrap();
    fs::write(
        data.join("snapshots.json"),
        serde_json::to_vec(snapshots).unwrap(),
    )
    .unwrap();
}

fn ids(snapshots: &[Made]) -> Vec<&str> {
    snapshots.iter().map(|made| made.id.as_str()).collect()
}

/// An upkeep that only prunes, through `DELETE_STAND_IN`, the record `snapshots` in `folder/data`.
fn pruner(folder: &Path, snapshots: &[Made], restored_from: Option<&str>) -> Upkeep {
    executable(&folder.join("pt-cloud"), DELETE_STAND_IN);
    record(&folder.join("data"), snapshots);
    Upkeep {
        program: folder.join("pt-cloud").into(),
        args: vec![folder.into()],
        forge_key: None,
        sandbox_id: "sandbox-old".to_owned(),
        image: None,
        sandbox: Vec::new(),
        replace_at: SystemTime::now() + Duration::from_secs(3600),
        every: Duration::from_secs(3600),
        turns_wait: WAIT,
        slack: None,
        data: folder.join("data"),
        restored_from: restored_from.map(str::to_owned),
    }
}

fn deletes(folder: &Path) -> Vec<String> {
    fs::read_to_string(folder.join("deletes"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn a_prune_never_deletes_the_newest_or_the_snapshot_the_instance_was_restored_from() {
    let folder = tempfile::tempdir().unwrap();
    // Older than any day kept, so only the newest 24 keep any of them.
    let old = hourly(26, unix_now() - 40 * DAY);
    let upkeep = pruner(folder.path(), &old, Some("old-25"));

    upkeep.prune().await;

    assert_eq!(deletes(folder.path()), ["old-24"]);
    let left = recorded_snapshots(&upkeep.data).unwrap();
    assert_eq!(left.len(), 25);
    assert_eq!(left[0].id, "old-25", "the snapshot it was restored from");
    assert_eq!(left[24].id, "old-0", "the newest");

    // With one snapshot left, even one past every day kept stays.
    let folder = tempfile::tempdir().unwrap();
    let upkeep = pruner(folder.path(), &hourly(1, unix_now() - 40 * DAY), None);
    upkeep.prune().await;
    assert!(deletes(folder.path()).is_empty());
    assert_eq!(ids(&recorded_snapshots(&upkeep.data).unwrap()), ["old-0"]);
}

#[tokio::test]
async fn a_failed_delete_stays_recorded_and_the_next_prune_tries_it_again() {
    let folder = tempfile::tempdir().unwrap();
    let upkeep = pruner(folder.path(), &hourly(27, unix_now() - 40 * DAY), None);
    fs::write(folder.path().join("refuse"), "old-26\n").unwrap();

    upkeep.prune().await;

    // A failure doesn't stop the deletes after it.
    assert_eq!(deletes(folder.path()), ["old-26", "old-25", "old-24"]);
    let left = recorded_snapshots(&upkeep.data).unwrap();
    assert_eq!(ids(&left[..2]), ["old-26", "old-23"]);
    assert_eq!(left.len(), 25);

    fs::remove_file(folder.path().join("refuse")).unwrap();
    upkeep.prune().await;
    assert_eq!(
        deletes(folder.path()),
        ["old-26", "old-25", "old-24", "old-26"]
    );
    assert_eq!(recorded_snapshots(&upkeep.data).unwrap().len(), 24);
}

#[tokio::test]
async fn a_snapshot_coreweave_says_is_gone_is_dropped_from_the_record() {
    let folder = tempfile::tempdir().unwrap();
    let upkeep = pruner(folder.path(), &hourly(25, unix_now() - 40 * DAY), None);
    // Deleted by hand meanwhile: `pt-cloud snapshot-delete` succeeds for it, as the SDK's
    // `missingOk` does.
    upkeep.prune().await;
    assert_eq!(deletes(folder.path()), ["old-24"]);
    assert!(
        !ids(&recorded_snapshots(&upkeep.data).unwrap()).contains(&"old-24"),
        "the gone snapshot stays recorded"
    );
}

#[tokio::test]
async fn a_record_it_cant_read_deletes_nothing_and_fails_no_snapshot() {
    let instance = Instance::start().await;
    let file = instance.path("data/snapshots.json");
    fs::write(&file, "not a record").unwrap();
    let upkeep = instance.upkeep(SystemTime::now() + Duration::from_secs(3600), WAIT);

    let taken = upkeep.snapshot(&instance.host, None).await.unwrap();
    assert_eq!(taken.unwrap().id, "snapshot-1");
    upkeep.prune().await;

    assert_eq!(fs::read_to_string(&file).unwrap(), "not a record");
    assert_eq!(instance.calls().len(), 1, "{:?}", instance.calls());
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_failed_replacement_records_its_snapshot_and_the_snapshot_after_it_prunes() {
    let instance = Instance::start().await;
    fs::write(instance.path("failures"), "1").unwrap();
    record(&instance.path("data"), &hourly(26, unix_now() - 40 * DAY));
    let upkeep = instance.upkeep(UNIX_EPOCH, Duration::from_secs(2));
    let (_upgrades, received) = mpsc::channel(1);

    let replaced = tokio::time::timeout(WAIT, upkeep.run(&instance.host, received))
        .await
        .unwrap();

    assert_eq!(replaced.successor.sandbox_id, "successor-2");
    let calls: Vec<Value> = instance
        .calls()
        .into_iter()
        .map(|call| call["args"].clone())
        .collect();
    let delete = |id: &str| json!(["snapshot-delete", "--snapshot", id]);
    assert_eq!(
        calls,
        [
            replace_args("example/server:1"),
            json!(["snapshot", "--sandbox", "sandbox-old"]),
            delete("old-25"),
            delete("old-24"),
            delete("old-23"),
            delete("old-22"),
            replace_args("example/server:1")
        ]
    );
    // The failed replacement's snapshot is recorded, and kept as one of the newest; the successful
    // one's is the successor's to record.
    let left = recorded_snapshots(&instance.path("data")).unwrap();
    assert_eq!(left.len(), 24);
    let made = |id: &str| left.iter().find(|made| made.id == id).map(|made| made.why);
    assert_eq!(made("replacement-1"), Some(Why::Replacement));
    assert_eq!(made("snapshot-1"), Some(Why::Hourly));
    assert_eq!(made("replacement-2"), None);
    drop(replaced);
    instance.host.shutdown().await;
}

#[tokio::test]
async fn the_record_survives_a_replacement_and_the_successor_adds_the_snapshot_it_came_from() {
    let instance = Instance::start().await;
    let before = hourly(3, unix_now() - HOUR);
    record(&instance.path("data"), &before);
    let upkeep = instance.upkeep(SystemTime::now() + Duration::from_secs(3600), WAIT);
    let replaced = upkeep
        .replace(&instance.host, "example/server:2")
        .await
        .unwrap();
    drop(replaced);
    instance.host.shutdown().await;

    // The successor runs on what the stand-in's snapshot restored, which `pt-cloud replace` named.
    let data = instance.path("snapshot-1");
    let host = Arc::new(host(&data, instance.folder.path(), 5).await);
    let mut successor = instance.upkeep(SystemTime::now() + Duration::from_secs(3600), WAIT);
    successor.sandbox_id = "sandbox-new".to_owned();
    successor.data = data.clone();
    successor.restored_from = Some("replacement-1".to_owned());
    successor.every = Duration::from_millis(100);
    let running = tokio::spawn({
        let host = Arc::clone(&host);
        async move { successor.run(&host, mpsc::channel(1).1).await }
    });
    let recorded = tokio::time::timeout(WAIT, async {
        loop {
            let recorded = recorded_snapshots(&data).unwrap();
            if recorded.len() >= 5 {
                return recorded;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the successor never snapshotted");
    running.abort();

    assert_eq!(recorded[..3], before);
    assert_eq!(
        recorded[3..5]
            .iter()
            .map(|made| (made.id.as_str(), made.why))
            .collect::<Vec<_>>(),
        [
            ("replacement-1", Why::Replacement),
            ("snapshot-1", Why::Hourly)
        ]
    );
    host.shutdown().await;
}
