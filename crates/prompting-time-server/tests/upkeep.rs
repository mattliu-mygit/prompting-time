//! The upkeep against a stand-in `pt-cloud`, a script that records each call, reads the database
//! the way a snapshot would see it, and answers as `pt-cloud` does. Nothing calls CoreWeave.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prompting_time_api::{
    ConversationWorkspaceRequest, CreateConversationRequest, Host, HostOptions,
    InstallPluginRequest, PluginSource, Request, RoutingProfile,
};
use prompting_time_core::plugins::PluginProcess;
use prompting_time_server::upkeep::{
    Successor, Upkeep, listen_for_upgrades, request_upgrade, sandbox_started,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(20);

/// `pt-cloud` with the folder it works in as its first argument. Each call appends
/// `{"args", "key"}` to `calls`. With a `gate` file, `snapshot` writes `running`, waits for `go`,
/// and records in `seen` the log's size as it started and the conversations the database held as it
/// finished. `replace` fails as long as `failures` holds a number above the replacements so far.
const STAND_IN: &str = r#"#!/usr/bin/env python3
import json, os, sqlite3, sys, time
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
    failures = int(open(path("failures")).read()) if os.path.exists(path("failures")) else 0
    if count <= failures:
        open(path(f"failed-{count}"), "w").close()
        sys.stderr.write("pt-cloud: quota exceeded\n")
        sys.exit(1)
    print(json.dumps({"sandbox_id": f"successor-{count}", "url": "https://successor.test"}))
"#;

struct Instance {
    folder: TempDir,
    host: Arc<Host>,
}

impl Instance {
    async fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let stand_in = folder.path().join("pt-cloud");
        fs::write(&stand_in, STAND_IN).unwrap();
        fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o755)).unwrap();
        let host = Arc::new(
            Host::start(HostOptions {
                data_dir: folder.path().join("data"),
                plugin_state_dir: Some(folder.path().join("state")),
                plugin_withheld_variables: &[],
                max_root_runs: 5,
                codex_signed_in: Some(false),
                cli_dir: Some(folder.path().join("no-clis")),
            })
            .await,
        );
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
            slack: None,
        }
    }

    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.path("calls"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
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

    let snapshot = upkeep.snapshot(&instance.host);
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

    assert_eq!(snapshot.unwrap(), "snapshot-1");
    let seen: Value = serde_json::from_slice(&fs::read(instance.path("seen")).unwrap()).unwrap();
    assert_eq!(seen, json!({"log": 0, "conversations": 1}));
    assert_eq!(
        instance.calls(),
        [json!({"args": ["snapshot", "--sandbox", "sandbox-old"], "key": "invented-forge-key"})]
    );
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_failed_replacement_keeps_the_instance_and_tries_again_next_period() {
    let instance = Instance::start().await;
    fs::write(instance.path("failures"), "1").unwrap();
    let upkeep = instance.upkeep(UNIX_EPOCH, Duration::from_secs(2));
    let (_upgrades, received) = mpsc::channel(1);

    let running = tokio::spawn({
        let host = Arc::clone(&instance.host);
        async move { upkeep.run(&host, received).await }
    });
    instance.appears("failed-1").await;
    // Writes resume between the failure and the next try, two seconds later.
    tokio::time::timeout(Duration::from_secs(1), instance.create("between"))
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
    let calls = instance.calls();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|call| call["args"] == replace_args("example/server:1"))
    );
    // A replaced instance keeps writes held until it exits.
    let held = instance.create("after");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!held.is_finished());
    instance.host.shutdown().await;
}

#[tokio::test]
async fn a_replacement_stops_the_plugins_and_a_failed_one_starts_them_again() {
    let instance = Instance::start().await;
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
    fs::write(
        &run,
        format!(
            "#!/bin/sh
echo started >> '{}'
exec sleep 600
",
            instance.path("starts").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o755)).unwrap();
    let install = Request::InstallPlugin(InstallPluginRequest {
        source: PluginSource::Folder {
            path: plugin.display().to_string(),
        },
    });
    instance
        .host
        .handler()
        .handle(install, &|_| {})
        .await
        .unwrap();
    let starts = || {
        fs::read_to_string(instance.path("starts"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    instance.appears("starts").await;
    assert!(plugin_runs(&instance.host).await);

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

async fn plugin_runs(host: &Host) -> bool {
    let plugins = host.handler().plugins().unwrap().list().await;
    matches!(plugins[0].process, PluginProcess::Started { .. })
}

#[tokio::test]
async fn upgrade_replaces_the_instance_with_the_image_it_names() {
    let instance = Instance::start().await;
    fs::write(instance.path("failures"), "1").unwrap();
    let socket = instance.path("upgrade.sock");
    let upgrades = listen_for_upgrades(&socket).unwrap();
    let mode = fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "only this user may ask");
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

/// `time` to the whole second, as the record keeps it.
fn seconds(time: SystemTime) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(time.duration_since(UNIX_EPOCH).unwrap().as_secs())
}
