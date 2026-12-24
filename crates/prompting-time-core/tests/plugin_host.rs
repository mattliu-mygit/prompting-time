// A fake plugin, laid out like Whooper's release: a manifest, shell commands, and a settings schema.
// Its start command takes the run lock the way whooper-run does. Everything is invented and local:
// nothing here reaches the network, GitHub, Slack, or a model.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use eevee_os::spawn::Spawn;
use prompting_time_core::plugins::{
    ACTION_OUTPUT_LIMIT, ActionRequest, Need, PluginChange, PluginError, PluginHost,
    PluginHostConfig, PluginProcess, PluginSource,
};
use prompting_time_core::spawn::TokioSpawn;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const NAME: &str = "fake-agent";
const MISSING_TOOL: &str = "prompting-time-fixture-missing-tool";

const RUN: &str = r#"#!/bin/sh
# Holds the run lock as whooper-run does, then runs until stopped, with a child in its process group
# like a round in progress.
state="$XDG_STATE_HOME/fake-agent"
lock="$state/run.lock"
mkdir -p "$state"
printf '%s' "$XDG_CACHE_HOME" > "$state/cache-home"
if [ -f "$XDG_STATE_HOME/fail-start" ]; then
  echo "fake-run: no config at the fixture path" >&2
  exit 3
fi
if ! mkdir "$lock" 2>/dev/null; then
  holder="$(cat "$lock/pid" 2>/dev/null)"
  if [ -n "$holder" ] && ps -o command= -p "$holder" 2>/dev/null | grep -q fake-run; then
    echo "fake-run: process $holder already runs" >&2
    exit 1
  fi
  rm -rf "$lock"
  mkdir "$lock" || exit 1
fi
echo $$ > "$lock/pid.tmp" && mv "$lock/pid.tmp" "$lock/pid"
trap 'rm -rf "$lock"' EXIT
trap 'exit 130' TERM INT
echo "fake-run started"
sleep 600 &
echo $! > "$state/child.pid"
while :; do sleep 0.1; done
"#;

const STATUS: &str = r#"#!/bin/sh
[ "$1" = --json ] || exit 2
printf '{"version": 1, "loop": {"running": true, "pid": null}, "paused": false}\n'
"#;

const SETTINGS: &str = r#"#!/bin/sh
settings="$XDG_STATE_HOME/fake-agent.settings.json"
case "$1" in
  get)
    # Once the test leaves settings-gate, this run says it started and waits until the test lets it
    # go on; later runs do not wait.
    if [ -f "$XDG_STATE_HOME/settings-gate" ]; then
      rm "$XDG_STATE_HOME/settings-gate"
      touch "$XDG_STATE_HOME/settings-started"
      while [ ! -f "$XDG_STATE_HOME/settings-go" ]; do sleep 0.05; done
      cat bin/fake-settings > /dev/null || exit 9
    fi
    if [ -f "$settings" ]; then cat "$settings"; else printf '{"jobs": {"review": "sh"}}\n'; fi ;;
  set)
    case "$2" in
      *'"interval_minutes":3'*) echo "fake-settings: interval_minutes must be at least 5" >&2; exit 1 ;;
    esac
    printf '%s\n' "$2" > "$settings" ;;
  *) exit 2 ;;
esac
"#;

const SUBMIT: &str = r#"#!/bin/sh
# Answers like whooper-submit: --print saves the request in the state folder, names the file, and
# prints its fingerprint, the file's SHA-256; --expect refuses a changed request with 13; and a review
# that mentions someone is refused with 12. The runs "outside" and "mismatch" save the request outside
# the state folder, or a file that does not match the fingerprint.
run="$1"
shift
printf '%s\n' "$run $*" >> "$XDG_STATE_HOME/fake-agent-submit.log"
request="request for $run"
fingerprint="$(printf '%s' "$request" | shasum -a 256 | cut -d ' ' -f 1)"
if [ "$run" = mentions ]; then
  echo "fake-submit: nothing posted: the review @-mentions someone" >&2
  exit 12
fi
while [ $# -gt 0 ]; do
  case "$1" in
    --print)
      # The run "huge" prints more than PT keeps before its request and fingerprint.
      [ "$run" = huge ] && head -c 9000000 /dev/zero | tr '\0' x && echo
      file="$XDG_STATE_HOME/fake-agent/runs/$run/submit-request.json"
      [ "$run" = outside ] && file="$XDG_STATE_HOME/outside-request.json"
      mkdir -p "$(dirname "$file")"
      printf '%s' "$request" > "$file"
      [ "$run" = mismatch ] && printf ' changed later' >> "$file"
      echo "printed the request to $file; nothing posted"
      echo "fingerprint: $fingerprint"
      exit 0 ;;
    --expect) [ "$2" = "$fingerprint" ] || { echo "fake-submit: the drafts changed" >&2; exit 13; }; shift ;;
  esac
  shift
done
echo "posted the review"
"#;

const RERUN: &str = r#"#!/bin/sh
# A row action of status format 2: logs the arguments it was given, after its fixed one.
printf '%s\n' "$*" >> "$XDG_STATE_HOME/fake-agent-rerun.log"
echo "queued again"
"#;

const SLOW: &str = r#"#!/bin/sh
# Says it started, waits until the test lets it go on, then reads a file of its own plugin folder,
# its working directory.
touch "$XDG_STATE_HOME/slow-started"
while [ ! -f "$XDG_STATE_HOME/slow-go" ]; do sleep 0.05; done
cat bin/fake-slow > /dev/null && echo "read its own files"
"#;

const HANG: &str = r#"#!/bin/sh
# Hangs, as a status action stuck on the network would, with a child in its process group; writes
# both process IDs, the leader's last and whole, so the test can check that they end.
sleep 600 &
echo $! > "$XDG_STATE_HOME/hang-child.pid"
echo $$ > "$XDG_STATE_HOME/hang.pid.tmp" && mv "$XDG_STATE_HOME/hang.pid.tmp" "$XDG_STATE_HOME/hang.pid"
wait
"#;

const DUMP: &str = r#"#!/bin/sh
# Prints as many bytes as its argument says.
head -c "$1" /dev/zero | tr '\0' x
"#;

const PROGRESS: &str = r#"#!/bin/sh
# Reports each step as a plugin should: writes a temporary file in the progress file's folder and
# renames it over the file. Prints the file's path so the test can check that it is gone afterwards.
echo "$PROMPTING_TIME_PROGRESS"
for step in "Committing fix 1 of 2" "Committing fix 2 of 2" "  Pushing the branch  "; do
  printf '%s\n' "$step" > "$PROMPTING_TIME_PROGRESS.tmp"
  mv "$PROMPTING_TIME_PROGRESS.tmp" "$PROMPTING_TIME_PROGRESS"
  sleep 0.8
done
"#;

struct Fixture {
    root: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn config(&self) -> PluginHostConfig {
        PluginHostConfig {
            plugins_dir: self.path("plugins"),
            state_home: self.path("state"),
            cache_home: self.path("cache"),
            downloader: self.path("fake-curl"),
            withheld_variables: &[],
            plugin_users: false,
            readable: Vec::new(),
            storage_helper: None,
            forge_key_file: None,
        }
    }

    fn host(&self) -> PluginHost {
        PluginHost::new(self.config()).unwrap()
    }

    fn state_dir(&self) -> PathBuf {
        self.path("state").join(NAME)
    }

    /// Writes the fake plugin to `source/fake-agent-0.1.0/` with these prerequisites besides `sh`.
    fn plugin(&self, extra_prerequisites: Value) -> PathBuf {
        let folder = self.path("source").join("fake-agent-0.1.0");
        let mut prerequisites = vec![json!({ "command": "sh", "purpose": "Runs the scripts." })];
        prerequisites.extend(extra_prerequisites.as_array().unwrap().iter().cloned());
        prerequisites.push(json!({
            "command": MISSING_TOOL,
            "purpose": "Runs the jobs the settings give it.",
            "only_when": { "setting": "jobs", "value": "missing-agent" }
        }));
        let manifest = json!({
            "manifest_version": 1,
            "name": NAME,
            "title": "Fake agent",
            "version": "0.1.0",
            "description": "An invented background agent.",
            "start": ["bin/fake-run"],
            "prerequisites": prerequisites,
            "page": { "entry": "page/index.html", "protocol": 2 },
            "settings": "schemas/settings.json",
            "actions": [
                { "name": "status", "title": "Status", "description": "Prints status.",
                  "command": ["bin/fake-status", "--json"], "confirm": false },
                { "name": "get-settings", "title": "Read settings", "description": "Prints them.",
                  "command": ["bin/fake-settings", "get"], "confirm": false },
                { "name": "save-settings", "title": "Save settings", "description": "Saves them.",
                  "command": ["bin/fake-settings", "set"], "confirm": false },
                { "name": "submit", "title": "Submit", "description": "Posts a review.",
                  "command": ["bin/fake-submit"], "confirm": true },
                { "name": "rerun", "title": "Rerun", "description": "Runs a job again.",
                  "command": ["bin/fake-rerun", "--now"], "confirm": false },
                { "name": "dump", "title": "Dump", "description": "Prints many bytes.",
                  "command": ["bin/fake-dump"], "confirm": false },
                { "name": "progress", "title": "Progress", "description": "Reports its steps.",
                  "command": ["bin/fake-progress"], "confirm": false },
                { "name": "slow", "title": "Slow", "description": "Waits, then reads its files.",
                  "command": ["bin/fake-slow"], "confirm": false },
                { "name": "hang", "title": "Hang", "description": "Never ends.",
                  "command": ["bin/fake-hang"], "confirm": false, "timeout_seconds": 2 },
                { "name": "backfill", "title": "Backfill", "description": "Runs as long as it needs.",
                  "command": ["bin/fake-slow"], "confirm": false, "timeout_seconds": null }
            ],
            "status": {
                "format": 2,
                "groups": [
                    { "id": "failed", "title": "Run failed", "needs_you": true, "order": 1 },
                    { "id": "done", "title": "Done", "needs_you": false, "order": 2 }
                ],
                "item_actions": ["rerun", "submit"]
            }
        });
        fs::create_dir_all(folder.join("schemas")).unwrap();
        fs::write(
            folder.join("prompting-time-plugin.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(
            folder.join("schemas/settings.json"),
            r#"{"type": "object", "properties": {"jobs": {"type": "object"}}}"#,
        )
        .unwrap();
        for (name, body) in [
            ("fake-run", RUN),
            ("fake-status", STATUS),
            ("fake-settings", SETTINGS),
            ("fake-submit", SUBMIT),
            ("fake-rerun", RERUN),
            ("fake-dump", DUMP),
            ("fake-slow", SLOW),
            ("fake-progress", PROGRESS),
            ("fake-hang", HANG),
        ] {
            executable(&folder.join("bin").join(name), body);
        }
        folder
    }

    /// Packs the plugin folder the way Whooper's build-release does: one folder in a .tar.gz.
    fn archive(&self, folder: &Path) -> (PathBuf, String) {
        let archive = self.path("fake-agent-0.1.0.tar.gz");
        let status = std::process::Command::new("tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(folder.parent().unwrap())
            .arg(folder.file_name().unwrap())
            .status_locked()
            .unwrap();
        assert!(status.success());
        let sha256 = format!("{:x}", Sha256::digest(fs::read(&archive).unwrap()));
        (archive, sha256)
    }

    /// Starts the start command outside PT, as a terminal would, in its own process group.
    fn start_elsewhere(&self, folder: &Path) -> Child {
        std::process::Command::new(folder.join("bin/fake-run"))
            .env("XDG_STATE_HOME", self.path("state"))
            .stdout(Stdio::null())
            // The shell reports its stopped sleep on stderr when the test stops it.
            .stderr(Stdio::null())
            .process_group(0)
            .spawn_locked()
            .unwrap()
    }

    fn lock_pid(&self) -> Option<u32> {
        fs::read_to_string(self.state_dir().join("run.lock/pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    fn submit_log(&self) -> String {
        fs::read_to_string(self.path("state").join("fake-agent-submit.log")).unwrap_or_default()
    }
}

/// Writes `body` to `path` as an executable through `sh`, so this process never holds `path` open
/// for writing: a child another test thread forks meanwhile would inherit it, and Linux refuses to
/// run a file held open for writing ("Text file busy").
fn executable(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut sh = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn_locked()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status_locked()
        .is_ok_and(|status| status.success())
}

fn stop_elsewhere(mut child: Child) {
    let _ = std::process::Command::new("/bin/kill")
        .args(["-TERM", "--", &format!("-{}", child.id())])
        .status_locked();
    let _ = child.wait();
}

async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    for _ in 0..200 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting until {what}");
}

fn action(name: &str, args: &[&str], confirmed_fingerprint: Option<String>) -> ActionRequest {
    ActionRequest {
        plugin: NAME.to_owned(),
        action: name.to_owned(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        confirmed_fingerprint,
    }
}

async fn only_plugin(host: &PluginHost) -> prompting_time_core::plugins::PluginSnapshot {
    let mut plugins = host.list().await;
    assert_eq!(plugins.len(), 1);
    plugins.remove(0)
}

#[tokio::test]
async fn an_archive_install_unpacks_checks_starts_and_stops_its_process_group() {
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    let host = fixture.host();
    let mut changes = host.subscribe();

    let snapshot = host
        .install(PluginSource::Archive {
            path: archive.clone(),
            sha256: sha256.to_ascii_uppercase(),
        })
        .await
        .unwrap();

    assert_eq!(snapshot.manifest.name, NAME);
    assert_eq!(snapshot.folder, fixture.path("plugins").join(NAME));
    assert!(snapshot.folder.join("bin/fake-run").exists());
    assert_eq!(
        snapshot.source,
        PluginSource::Archive {
            path: archive,
            sha256: sha256.clone()
        },
        "the checksum is recorded in lowercase"
    );
    assert_eq!(snapshot.state_folder, fixture.state_dir());
    assert!(snapshot.settings_schema.contains("jobs"));
    assert_eq!(snapshot.settings_error, None);
    let sh = &snapshot.prerequisites[0];
    assert!(sh.needed && sh.path.is_some());
    let conditional = &snapshot.prerequisites[1];
    assert_eq!(conditional.command, MISSING_TOOL);
    assert!(!conditional.needed, "the settings give no job to it");
    assert_eq!(conditional.path, None);
    let PluginProcess::Started { pid } = snapshot.process else {
        panic!("PT starts the plugin it installs: {:?}", snapshot.process);
    };
    eventually("the start command holds the run lock", || {
        fixture.lock_pid() == Some(pid)
    })
    .await;
    eventually("the round-like child runs", || {
        fixture.state_dir().join("child.pid").exists()
    })
    .await;
    let child: u32 = fs::read_to_string(fixture.state_dir().join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        fs::read_to_string(fixture.state_dir().join("cache-home")).unwrap(),
        fixture.path("cache").display().to_string(),
        "the start command gets the cache home"
    );
    assert_eq!(
        changes.recv().await.unwrap(),
        PluginChange {
            plugin: NAME.to_owned(),
            files: Some(Vec::new())
        },
        "PT's own changes list no files"
    );

    host.shutdown().await;

    assert!(!alive(pid), "the start command stopped");
    assert!(!alive(child), "SIGTERM reached the whole process group");
    assert_eq!(
        fixture.lock_pid(),
        None,
        "the start command cleaned up its lock"
    );
    let reopened = fixture.host();
    let snapshot = only_plugin(&reopened).await;
    assert_eq!(snapshot.manifest.name, NAME, "the install was recorded");
    let PluginProcess::NotRunning { exit: None } = snapshot.process else {
        panic!("a reopened host starts nothing until start_installed");
    };
    reopened.shutdown().await;
}

#[tokio::test]
async fn a_checksum_mismatch_installs_nothing() {
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    let host = fixture.host();

    let error = host
        .install(PluginSource::Archive {
            path: archive,
            sha256: "0".repeat(64),
        })
        .await
        .unwrap_err();

    match error {
        PluginError::ChecksumMismatch { expected, actual } => {
            assert_eq!(expected, "0".repeat(64));
            assert_eq!(actual, sha256);
        }
        other => panic!("expected a checksum refusal, got {other:?}"),
    }
    assert!(host.list().await.is_empty());
    let plugins_dir = fixture.path("plugins");
    assert!(!plugins_dir.join(NAME).exists());
    assert!(!plugins_dir.join(format!("{NAME}.json")).exists());
    assert_eq!(
        fs::read_dir(plugins_dir.join(".staging")).unwrap().count(),
        0,
        "nothing is left in the staging folder"
    );
    assert!(!fixture.state_dir().exists(), "nothing started");
    assert!(matches!(
        host.install(PluginSource::Archive {
            path: PathBuf::from("relative.tar.gz"),
            sha256: "0".repeat(64)
        })
        .await,
        Err(PluginError::InvalidRequest(_))
    ));
    assert!(matches!(
        host.install(PluginSource::Archive {
            path: fixture.path("fake-agent-0.1.0.tar.gz"),
            sha256: "not hex".to_owned()
        })
        .await,
        Err(PluginError::InvalidRequest(_))
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn a_release_is_downloaded_over_https_and_checked() {
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    executable(
        &fixture.path("fake-curl"),
        &format!(
            r#"#!/bin/sh
while [ $# -gt 1 ]; do
  [ "$1" = --output ] && {{ output="$2"; shift; }}
  shift
done
printf '%s\n' "$1" > "{downloaded}"
case "$1" in
  *missing*) echo "curl: (22) The requested URL returned error: 404" >&2; exit 22 ;;
esac
cp "{archive}" "$output"
"#,
            downloaded = fixture.path("downloaded-url").display(),
            archive = archive.display()
        ),
    );
    let host = fixture.host();
    let url = "https://downloads.example.invalid/v0.1.0/fake-agent-0.1.0.tar.gz";

    let snapshot = host
        .install(PluginSource::Release {
            url: url.to_owned(),
            sha256: sha256.clone(),
        })
        .await
        .unwrap();

    assert_eq!(
        fs::read_to_string(fixture.path("downloaded-url"))
            .unwrap()
            .trim(),
        url
    );
    assert_eq!(
        snapshot.source,
        PluginSource::Release {
            url: url.to_owned(),
            sha256: sha256.clone()
        }
    );
    match host
        .install(PluginSource::Release {
            url: "https://downloads.example.invalid/missing.tar.gz".to_owned(),
            sha256: sha256.clone(),
        })
        .await
    {
        Err(PluginError::Download(message)) => assert!(message.contains("404"), "{message}"),
        other => panic!("expected a download failure, got {other:?}"),
    }
    assert!(matches!(
        host.install(PluginSource::Release {
            url: "http://downloads.example.invalid/fake-agent-0.1.0.tar.gz".to_owned(),
            sha256,
        })
        .await,
        Err(PluginError::InvalidRequest(_))
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn a_copy_holding_the_run_lock_is_attached_and_left_running_when_pt_quits() {
    let fixture = Fixture::new();
    let folder = fixture.plugin(json!([]));
    let elsewhere = fixture.start_elsewhere(&folder);
    let pid = elsewhere.id();
    eventually("the terminal copy holds the run lock", || {
        fixture.lock_pid() == Some(pid)
    })
    .await;
    let host = fixture.host();

    let snapshot = host
        .install(PluginSource::Folder {
            path: folder.clone(),
        })
        .await
        .unwrap();

    assert_eq!(snapshot.process, PluginProcess::RunningElsewhere { pid });
    assert_eq!(
        snapshot.folder,
        folder.canonicalize().unwrap(),
        "a folder runs in place"
    );
    assert!(!fixture.path("plugins").join(NAME).exists());
    host.shutdown().await;
    assert!(alive(pid), "PT leaves a copy it did not start running");
    assert_eq!(fixture.lock_pid(), Some(pid));
    stop_elsewhere(elsewhere);
}

#[tokio::test]
async fn a_stale_run_lock_does_not_keep_pt_from_starting_the_plugin() {
    let fixture = Fixture::new();
    let folder = fixture.plugin(json!([]));
    // The lock names a live process that is not the start command: this test's own.
    let lock = fixture.state_dir().join("run.lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("pid"), std::process::id().to_string()).unwrap();
    let host = fixture.host();

    let snapshot = host
        .install(PluginSource::Folder { path: folder })
        .await
        .unwrap();

    let PluginProcess::Started { pid } = snapshot.process else {
        panic!("a stale lock holds nothing: {:?}", snapshot.process);
    };
    eventually("PT's copy takes the lock over", || {
        fixture.lock_pid() == Some(pid)
    })
    .await;
    host.shutdown().await;
    assert!(!alive(pid));
}

#[tokio::test]
async fn pt_reports_how_its_start_command_ended() {
    let fixture = Fixture::new();
    let folder = fixture.plugin(json!([]));
    fs::create_dir_all(fixture.path("state")).unwrap();
    fs::write(fixture.path("state").join("fail-start"), "").unwrap();
    let host = fixture.host();
    host.install(PluginSource::Folder { path: folder })
        .await
        .unwrap();

    let mut exit = None;
    for _ in 0..200 {
        if let PluginProcess::NotRunning {
            exit: Some(recorded),
        } = only_plugin(&host).await.process
        {
            exit = Some(recorded);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let exit = exit.expect("the start command's exit is recorded");
    assert_eq!(exit.code, Some(3));
    assert!(exit.output.contains("no config"), "{exit:?}");
    host.shutdown().await;
}

#[tokio::test]
async fn actions_return_their_output_and_exit_code_and_confirm_actions_need_a_fingerprint() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();

    let status = host.run_action(action("status", &[], None)).await.unwrap();
    assert_eq!(status.exit_code, Some(0));
    let json: Value = serde_json::from_str(&status.stdout).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(status.fingerprint, None);

    let preview = host
        .run_action(action("submit", &["run-1"], None))
        .await
        .unwrap();
    let expected = format!("{:x}", Sha256::digest(b"request for run-1"));
    assert_eq!(preview.exit_code, Some(0));
    assert_eq!(preview.fingerprint.as_deref(), Some(expected.as_str()));
    assert_eq!(
        preview.preview.as_deref(),
        Some("request for run-1"),
        "the preview is the saved request whose SHA-256 is the fingerprint"
    );
    assert_eq!(
        fixture.submit_log(),
        "run-1 --print\n",
        "a preview posts nothing"
    );

    let submitted = host
        .run_action(action("submit", &["run-1"], Some(expected.clone())))
        .await
        .unwrap();
    assert_eq!(submitted.exit_code, Some(0));
    assert!(submitted.stdout.contains("posted the review"));
    assert!(
        fixture
            .submit_log()
            .ends_with(&format!("run-1 --expect {expected}\n"))
    );

    let changed = host
        .run_action(action("submit", &["run-1"], Some("b".repeat(64))))
        .await
        .unwrap();
    assert_eq!(changed.exit_code, Some(13));
    assert!(changed.stderr.contains("drafts changed"));

    let refused = host
        .run_action(action("submit", &["mentions"], None))
        .await
        .unwrap();
    assert_eq!(refused.exit_code, Some(12));
    assert_eq!(refused.fingerprint, None);
    assert!(refused.stderr.contains("@-mentions"));

    for (request, what) in [
        (
            action("status", &[], Some("a".repeat(64))),
            "a fingerprint for an action without confirm",
        ),
        (
            action("submit", &["run-1"], Some("not-hex".to_owned())),
            "a malformed fingerprint",
        ),
    ] {
        assert!(
            matches!(
                host.run_action(request).await,
                Err(PluginError::InvalidRequest(_))
            ),
            "{what}"
        );
    }
    assert!(matches!(
        host.run_action(action("missing", &[], None)).await,
        Err(PluginError::UnknownAction { .. })
    ));
    assert!(matches!(
        host.run_action(ActionRequest {
            plugin: "other".to_owned(),
            ..action("status", &[], None)
        })
        .await,
        Err(PluginError::UnknownPlugin(_))
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn an_action_that_prints_more_than_pt_keeps_says_its_output_is_cut_off() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();
    let limit = ACTION_OUTPUT_LIMIT as usize;

    let whole = host
        .run_action(action("dump", &[&limit.to_string()], None))
        .await
        .unwrap();
    assert_eq!(whole.exit_code, Some(0));
    assert_eq!(whole.stdout.len(), limit);
    assert!(
        !whole.stdout_truncated,
        "output of exactly the limit is whole"
    );

    let cut = host
        .run_action(action("dump", &[&(limit + 1).to_string()], None))
        .await
        .unwrap();
    assert_eq!(cut.exit_code, Some(0));
    assert_eq!(cut.stdout.len(), limit, "PT keeps the start");
    assert!(cut.stdout_truncated);
    host.shutdown().await;
}

#[tokio::test]
async fn a_row_action_gets_the_item_after_its_fixed_arguments_and_confirms_like_any_action() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let snapshot = host
        .install(PluginSource::Folder {
            path: fixture.plugin(json!([])),
        })
        .await
        .unwrap();
    let status = snapshot
        .manifest
        .status
        .expect("the manifest declares status format 2");
    assert_eq!(status.item_actions, vec!["rerun", "submit"]);

    let rerun = host
        .run_action(action("rerun", &["--item", "run-74c91b1d"], None))
        .await
        .unwrap();
    assert_eq!(rerun.exit_code, Some(0));
    assert_eq!(rerun.stdout.trim(), "queued again");
    assert_eq!(
        fs::read_to_string(fixture.path("state").join("fake-agent-rerun.log")).unwrap(),
        "--now --item run-74c91b1d\n",
        "the item follows the action's fixed arguments"
    );

    // A row action marked confirm previews first, with the item, then runs with the fingerprint.
    let preview = host
        .run_action(action("submit", &["run-2", "--item", "run-2"], None))
        .await
        .unwrap();
    let fingerprint = preview
        .fingerprint
        .expect("a preview prints its fingerprint");
    host.run_action(action(
        "submit",
        &["run-2", "--item", "run-2"],
        Some(fingerprint.clone()),
    ))
    .await
    .unwrap();
    assert_eq!(
        fixture.submit_log(),
        format!("run-2 --item run-2 --print\nrun-2 --item run-2 --expect {fingerprint}\n")
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_preview_shows_only_a_saved_request_in_the_state_folder_that_matches_its_fingerprint() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();

    for run in ["outside", "mismatch"] {
        assert!(
            matches!(
                host.run_action(action("submit", &[run], None)).await,
                Err(PluginError::MissingPreview(name)) if name == "submit"
            ),
            "{run}"
        );
    }
    assert!(
        fixture.path("state/outside-request.json").exists(),
        "the request outside the state folder was saved and named, and still not shown"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn saved_settings_go_through_the_plugin_and_decide_which_programs_are_needed() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();

    let refused = host
        .save_settings(NAME, r#"{"schedule": {"interval_minutes": 3}}"#)
        .await
        .unwrap();
    assert_eq!(refused.exit_code, Some(1));
    assert!(refused.stderr.contains("at least 5"));
    assert!(matches!(
        host.save_settings(NAME, "[1, 2]").await,
        Err(PluginError::InvalidRequest(_))
    ));

    let saved = host
        .save_settings(NAME, r#"{"jobs": {"review": "missing-agent"}}"#)
        .await
        .unwrap();
    assert_eq!(saved.exit_code, Some(0));
    let conditional = only_plugin(&host).await.prerequisites[1].clone();
    assert!(conditional.needed, "the settings now give a job to it");
    assert_eq!(conditional.path, None);
    host.shutdown().await;

    let reopened = fixture.host();
    reopened.start_installed().await;
    let snapshot = only_plugin(&reopened).await;
    assert_eq!(
        snapshot.process,
        PluginProcess::NotRunning { exit: None },
        "PT does not start a plugin whose needed program is missing"
    );
    reopened.shutdown().await;
}

#[tokio::test]
async fn a_missing_program_keeps_the_plugin_from_starting() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let snapshot = host
        .install(PluginSource::Folder {
            path: fixture.plugin(json!([
                { "command": "prompting-time-fixture-absent", "purpose": "Reads the fixture's data." }
            ])),
        })
        .await
        .unwrap();

    let absent = &snapshot.prerequisites[1];
    assert_eq!(absent.command, "prompting-time-fixture-absent");
    assert!(absent.needed && absent.path.is_none());
    assert_eq!(snapshot.process, PluginProcess::NotRunning { exit: None });
    assert_eq!(fixture.lock_pid(), None);
    host.shutdown().await;
}

#[tokio::test]
async fn a_change_in_the_state_folder_reaches_subscribers_as_its_relative_path() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();
    let mut changes = host.subscribe();
    let run = fixture.state_dir().join("runs/run-1");
    fs::create_dir_all(&run).unwrap();

    // FSEvents can take a moment to start delivering, so write until a change arrives.
    let seen = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            fs::write(run.join("drafts.json.tmp"), r#"{"event": "COMMENT"}"#).unwrap();
            fs::rename(run.join("drafts.json.tmp"), run.join("drafts.json")).unwrap();
            let wait = tokio::time::sleep(Duration::from_millis(500));
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    _ = &mut wait => break,
                    change = changes.recv() => {
                        let change = change.unwrap();
                        if change.files.as_ref().is_some_and(|files| {
                            files.iter().any(|file| file == "runs/run-1/drafts.json")
                        }) {
                            return change;
                        }
                    }
                }
            }
        }
    })
    .await
    .expect("a change event arrives");

    assert_eq!(seen.plugin, NAME);
    host.shutdown().await;
}

#[tokio::test]
async fn pt_stops_the_copy_it_started_on_request_and_starts_it_again() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let PluginProcess::Started { pid } = host
        .install(PluginSource::Folder {
            path: fixture.plugin(json!([])),
        })
        .await
        .unwrap()
        .process
    else {
        panic!("PT starts the plugin it installs");
    };
    eventually("the round-like child runs", || {
        fixture.state_dir().join("child.pid").exists()
    })
    .await;
    let child: u32 = fs::read_to_string(fixture.state_dir().join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let stopped = host.stop(NAME).await.unwrap();

    assert_eq!(
        stopped.process,
        PluginProcess::NotRunning { exit: None },
        "a stop PT asked for is not an exit to report"
    );
    assert!(!alive(pid), "the start command stopped");
    assert!(!alive(child), "SIGTERM reached the round in progress");
    assert_eq!(fixture.lock_pid(), None, "it released the run lock");
    assert_eq!(
        host.stop(NAME).await.unwrap().process,
        PluginProcess::NotRunning { exit: None },
        "stopping a stopped plugin changes nothing"
    );

    let started = host.start(NAME).await.unwrap();
    let PluginProcess::Started { pid: again } = started.process else {
        panic!("start runs the start command again: {:?}", started.process);
    };
    assert_ne!(again, pid);
    eventually("the new copy holds the run lock", || {
        fixture.lock_pid() == Some(again)
    })
    .await;
    assert_eq!(
        host.start(NAME).await.unwrap().process,
        PluginProcess::Started { pid: again },
        "starting a running plugin starts no second copy"
    );
    host.shutdown().await;
    assert!(!alive(again));
    assert!(matches!(host.start(NAME).await, Err(PluginError::Quitting)));
}

#[tokio::test]
async fn pt_neither_stops_nor_starts_over_a_copy_started_elsewhere() {
    let fixture = Fixture::new();
    let folder = fixture.plugin(json!([]));
    let elsewhere = fixture.start_elsewhere(&folder);
    let pid = elsewhere.id();
    eventually("the terminal copy holds the run lock", || {
        fixture.lock_pid() == Some(pid)
    })
    .await;
    let host = fixture.host();
    host.install(PluginSource::Folder { path: folder })
        .await
        .unwrap();

    match host.stop(NAME).await {
        Err(PluginError::StartedElsewhere {
            plugin,
            pid: holder,
        }) => {
            assert_eq!(plugin, NAME);
            assert_eq!(holder, pid);
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(alive(pid), "the copy PT did not start keeps running");
    assert_eq!(
        host.start(NAME).await.unwrap().process,
        PluginProcess::RunningElsewhere { pid },
        "start honors the run lock"
    );
    assert_eq!(fixture.lock_pid(), Some(pid));
    assert!(matches!(
        host.stop("other").await,
        Err(PluginError::UnknownPlugin(_))
    ));
    host.shutdown().await;
    stop_elsewhere(elsewhere);
}

#[tokio::test]
async fn start_runs_a_plugin_whose_start_command_exited() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.path("state")).unwrap();
    fs::write(fixture.path("state").join("fail-start"), "").unwrap();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();
    let mut exited = false;
    for _ in 0..200 {
        if let PluginProcess::NotRunning { exit: Some(exit) } = only_plugin(&host).await.process {
            assert_eq!(exit.code, Some(3));
            exited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(exited, "the failed start is recorded");
    fs::remove_file(fixture.path("state").join("fail-start")).unwrap();

    let PluginProcess::Started { pid } = host.start(NAME).await.unwrap().process else {
        panic!("start runs an exited plugin again");
    };
    eventually("it holds the run lock", || fixture.lock_pid() == Some(pid)).await;
    host.shutdown().await;
}

#[tokio::test]
async fn the_log_returns_the_end_of_what_the_start_command_printed() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();
    let log_path = fixture.path("plugins").join(format!("{NAME}.log"));
    eventually("the start command printed its first line", || {
        host.read_log(NAME)
            .is_ok_and(|log| log.text == "fake-run started")
    })
    .await;
    let log = host.read_log(NAME).unwrap();
    assert_eq!(log.path, log_path);
    assert!(!log.truncated);
    host.stop(NAME).await.unwrap();

    // A log past the limit comes back from its first whole line, with its end.
    let lines: Vec<String> = (0..20_000)
        .map(|index| format!("round {index}: done"))
        .collect();
    fs::write(&log_path, lines.join("\n") + "\n").unwrap();
    let long = host.read_log(NAME).unwrap();
    assert!(long.truncated);
    assert!(long.text.len() <= 256 * 1024);
    let first = long.text.lines().next().unwrap();
    assert!(lines.iter().any(|line| line == first), "{first:?}");
    assert_eq!(long.text.lines().last(), Some("round 19999: done"));

    fs::remove_file(&log_path).unwrap();
    let empty = host.read_log(NAME).unwrap();
    assert_eq!((empty.text.as_str(), empty.truncated), ("", false));
    assert!(matches!(
        host.read_log("other"),
        Err(PluginError::UnknownPlugin(_))
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn a_confirm_action_refuses_the_confirmation_flags_in_its_arguments() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();
    let fingerprint = "a".repeat(64);
    let expect_equals = format!("--expect={fingerprint}");

    for args in [
        vec!["run-1", "--expect", fingerprint.as_str()],
        vec!["run-1", expect_equals.as_str()],
        vec!["run-1", "--print"],
        vec!["run-1", "--print=yes"],
        vec!["--item", "--expect"],
        vec!["run-1", "--"],
    ] {
        for confirmed in [None, Some(fingerprint.clone())] {
            assert!(
                matches!(
                    host.run_action(action("submit", &args, confirmed.clone())).await,
                    Err(PluginError::InvalidRequest(message)) if message.contains("--print and --expect")
                ),
                "{args:?} {confirmed:?}"
            );
        }
    }
    assert_eq!(fixture.submit_log(), "", "nothing ran");

    // An action without confirm gets its arguments as they are.
    let rerun = host
        .run_action(action("rerun", &["--print"], None))
        .await
        .unwrap();
    assert_eq!(rerun.exit_code, Some(0));
    host.shutdown().await;
}

#[tokio::test]
async fn a_folder_install_refuses_a_folder_inside_the_plugins_folder() {
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    let host = fixture.host();
    host.install(PluginSource::Archive {
        path: archive,
        sha256,
    })
    .await
    .unwrap();
    let copy = fixture.path("plugins").join(NAME);
    assert!(copy.join("prompting-time-plugin.json").exists());

    assert!(matches!(
        host.install(PluginSource::Folder { path: copy.clone() }).await,
        Err(PluginError::InvalidRequest(message)) if message.contains("outside")
    ));
    assert!(
        copy.join("prompting-time-plugin.json").exists(),
        "the installed copy is kept"
    );
    host.shutdown().await;
}

/// With plugin users, as on the cloud instance, a host that can't switch users (not root, which
/// the root test `plugin_users` in prompting-time-server covers) runs none of a plugin's commands
/// and says why, and refuses a folder install, whose folder would become the plugin's.
#[tokio::test]
async fn with_plugin_users_a_host_that_isnt_root_runs_nothing_and_says_why() {
    if rustix::process::geteuid().is_root() {
        eprintln!("skipped: this test is for a host that isn't root");
        return;
    }
    let fixture = Fixture::new();
    let source = fixture.plugin(json!([]));
    let folder = fixture.path("plugins").join(NAME);
    fs::create_dir_all(fixture.path("plugins")).unwrap();
    fs::rename(&source, &folder).unwrap();
    // A plugin installed with its user, as a root host would have recorded it: here this test's,
    // who owns its files, as a plugin's user owns its own.
    let uid = fs::metadata(&folder).unwrap().uid();
    fs::write(
        fixture.path("plugins").join(format!("{NAME}.json")),
        json!({
            "source": { "kind": "release", "url": "https://example.invalid/a.tar.gz", "sha256": "0".repeat(64) },
            "folder": folder,
            "uid": uid,
            "grants": []
        })
        .to_string(),
    )
    .unwrap();
    let host = PluginHost::new(PluginHostConfig {
        plugin_users: true,
        ..fixture.config()
    })
    .unwrap();

    host.start_installed().await;

    let PluginProcess::NotRunning { exit: Some(exit) } = only_plugin(&host).await.process else {
        panic!("the plugin didn't start");
    };
    assert!(
        exit.output.contains(&format!("uid {uid} isn't kept apart"))
            && exit.output.contains("root"),
        "{}",
        exit.output
    );
    assert!(fixture.lock_pid().is_none());
    assert!(matches!(
        host.run_action(action("status", &[], None)).await,
        Err(PluginError::UserRefused { plugin, reason }) if plugin == NAME && reason.contains("root")
    ));
    assert!(matches!(
        host.install(PluginSource::Folder { path: source }).await,
        Err(PluginError::InvalidRequest(message)) if message.contains("user of its own")
    ));
    host.shutdown().await;
}

/// A plugin whose files aren't its user's, as after a restore that lost their owner, still lists,
/// not running, and says why; none of its commands runs.
#[tokio::test]
async fn a_plugin_whose_files_arent_its_users_lists_as_not_running_and_says_why() {
    let fixture = Fixture::new();
    let folder = fixture.path("plugins").join(NAME);
    fs::create_dir_all(fixture.path("plugins")).unwrap();
    fs::rename(fixture.plugin(json!([])), &folder).unwrap();
    let uid = fs::metadata(&folder).unwrap().uid() + 1;
    fs::write(
        fixture.path("plugins").join(format!("{NAME}.json")),
        json!({
            "source": { "kind": "release", "url": "https://example.invalid/a.tar.gz", "sha256": "0".repeat(64) },
            "folder": folder,
            "uid": uid,
            "grants": []
        })
        .to_string(),
    )
    .unwrap();
    let host = PluginHost::new(PluginHostConfig {
        plugin_users: true,
        ..fixture.config()
    })
    .unwrap();

    host.start_installed().await;

    let plugin = only_plugin(&host).await;
    assert_eq!(plugin.manifest.name, NAME);
    assert!(plugin.manifest.actions.is_empty());
    let PluginProcess::NotRunning { exit: Some(exit) } = plugin.process else {
        panic!("the plugin didn't say why it doesn't run");
    };
    assert!(
        exit.output.starts_with("Prompting Time didn't start it: ")
            && exit.output.contains("isn't the plugin's own file")
            && exit.output.ends_with("; install it again"),
        "{}",
        exit.output
    );
    assert!(fixture.lock_pid().is_none());
    assert!(matches!(
        host.start(NAME).await.unwrap().process,
        PluginProcess::NotRunning { exit: Some(_) }
    ));
    assert!(fixture.lock_pid().is_none());
    host.shutdown().await;
}

#[tokio::test]
async fn an_install_waits_for_the_actions_running_from_the_copy_it_replaces() {
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    let source = PluginSource::Archive {
        path: archive,
        sha256,
    };
    let host = fixture.host();
    host.install(source.clone()).await.unwrap();

    let slow = tokio::spawn({
        let host = host.clone();
        async move { host.run_action(action("slow", &[], None)).await }
    });
    eventually("the action runs", || {
        fixture.path("state/slow-started").exists()
    })
    .await;
    let install = tokio::spawn({
        let host = host.clone();
        async move { host.install(source).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !install.is_finished(),
        "the install waits while an action runs from the files it replaces"
    );
    // Waiting for the action does not hold up the lifecycle of plugins.
    tokio::time::timeout(Duration::from_secs(5), host.stop(NAME))
        .await
        .expect("stop does not wait for the install")
        .unwrap();

    fs::write(fixture.path("state/slow-go"), "").unwrap();
    let slow = slow.await.unwrap().unwrap();
    assert_eq!(slow.exit_code, Some(0), "{}", slow.stderr);
    assert_eq!(slow.stdout.trim(), "read its own files");
    install.await.unwrap().unwrap();
    host.shutdown().await;
}

#[tokio::test]
async fn an_install_refuses_while_an_action_with_no_time_limit_runs() {
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    let source = PluginSource::Archive {
        path: archive,
        sha256,
    };
    let host = fixture.host();
    host.install(source.clone()).await.unwrap();

    let backfill = tokio::spawn({
        let host = host.clone();
        async move { host.run_action(action("backfill", &[], None)).await }
    });
    eventually("the action runs", || {
        fixture.path("state/slow-started").exists()
    })
    .await;
    // Waiting could take hours, and the window's status reads would wait behind the install.
    let refused = tokio::time::timeout(Duration::from_secs(5), host.install(source.clone()))
        .await
        .expect("the install doesn't wait");
    assert!(
        matches!(&refused, Err(PluginError::UnlimitedActionRuns { plugin, action })
            if plugin == NAME && action == "backfill"),
        "{refused:?}"
    );
    fs::write(fixture.path("state/slow-go"), "").unwrap();
    assert_eq!(backfill.await.unwrap().unwrap().exit_code, Some(0));
    host.install(source).await.unwrap();
    host.shutdown().await;
}

#[tokio::test]
async fn arguments_larger_than_pt_passes_are_refused_before_anything_runs() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();

    let values = json!({ "notes": "x".repeat(2 * 1024 * 1024) }).to_string();
    assert!(
        matches!(
            host.save_settings(NAME, &values).await,
            Err(PluginError::InvalidRequest(message)) if message.contains("256 KiB")
        ),
        "settings too large to pass as one argument"
    );
    assert!(
        !fixture
            .path("state")
            .join("fake-agent.settings.json")
            .exists()
    );
    let many = vec!["x".repeat(1024); 300];
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert!(matches!(
        host.run_action(action("rerun", &many, None)).await,
        Err(PluginError::InvalidRequest(message)) if message.contains("256 KiB")
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn an_install_waits_for_the_settings_check_after_a_save() {
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    let source = PluginSource::Archive {
        path: archive,
        sha256,
    };
    let host = fixture.host();
    host.install(source.clone()).await.unwrap();

    fs::write(fixture.path("state/settings-gate"), "").unwrap();
    let save = tokio::spawn({
        let host = host.clone();
        async move {
            host.save_settings(NAME, r#"{"jobs": {"review": "sh"}}"#)
                .await
        }
    });
    eventually("the settings check runs", || {
        fixture.path("state/settings-started").exists()
    })
    .await;
    let install = tokio::spawn({
        let host = host.clone();
        async move { host.install(source).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !install.is_finished(),
        "the install waits while get-settings runs from the files it replaces"
    );

    fs::write(fixture.path("state/settings-go"), "").unwrap();
    let saved = save.await.unwrap().unwrap();
    assert_eq!(saved.exit_code, Some(0), "{}", saved.stderr);
    install.await.unwrap().unwrap();
    assert_eq!(only_plugin(&host).await.settings_error, None);
    host.shutdown().await;
}

#[tokio::test]
async fn a_preview_whose_output_is_cut_off_says_so() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();

    let error = host
        .run_action(action("submit", &["huge"], None))
        .await
        .unwrap_err();
    assert!(
        matches!(error, PluginError::PreviewTooLarge(ref action) if action == "submit"),
        "{error:?}"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn an_action_past_its_time_limit_is_killed_with_its_process_group_and_lets_an_install_go_on()
{
    let fixture = Fixture::new();
    let (archive, sha256) = fixture.archive(&fixture.plugin(json!([])));
    let source = PluginSource::Archive {
        path: archive,
        sha256,
    };
    let host = fixture.host();
    let installed = host.install(source.clone()).await.unwrap();
    let PluginProcess::Started { pid: started } = installed.process else {
        panic!("PT starts the plugin it installs: {:?}", installed.process);
    };

    // The action runs on a paused clock of its own, which a blocking task holds still until `go`:
    // a process can take seconds to start on a loaded Mac, so on a running clock the 2 s limit
    // could end the action before its script's first line.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let hang = tokio::task::spawn_blocking({
        let host = host.clone();
        move || {
            let paused = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .unwrap();
            paused.block_on(async move {
                let hang =
                    tokio::spawn(async move { host.run_action(action("hang", &[], None)).await });
                let _ = tokio::task::spawn_blocking(move || wait.recv()).await;
                hang.await.unwrap()
            })
        }
    });
    // The script and the two processes it starts before it writes hang.pid can each take seconds
    // to start on a loaded Mac, and the held clock keeps the action from ending first, so this
    // waits longer than `eventually`.
    tokio::time::timeout(Duration::from_secs(60), async {
        while !fixture.path("state/hang.pid").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the action runs");
    let pid = |name: &str| -> u32 {
        fs::read_to_string(fixture.path("state").join(name))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    };
    let (leader, child) = (pid("hang.pid"), pid("hang-child.pid"));
    // The install waits for the action's shared lock, as it does for any action.
    let install = tokio::spawn({
        let host = host.clone();
        async move { host.install(source).await }
    });

    go.send(()).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(10), hang)
        .await
        .expect("the action is stopped at its limit")
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&error, PluginError::TimedOut { action, seconds: 2 } if action == "hang"),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "hang took longer than 2 s and was stopped"
    );
    eventually("the action and its child end", || {
        !alive(leader) && !alive(child)
    })
    .await;
    // Stopping the copy it replaces is the install's first step past the lock; the rest, such as
    // restarting the state folder's watch, can take seconds under load.
    eventually(
        "the install goes on once the stopped action lets go of the lock",
        || !alive(started),
    )
    .await;
    install.await.unwrap().unwrap();
    host.shutdown().await;
}

#[tokio::test]
async fn an_action_reports_its_progress_in_order_and_its_progress_file_goes_away() {
    let fixture = Fixture::new();
    let host = fixture.host();
    host.install(PluginSource::Folder {
        path: fixture.plugin(json!([])),
    })
    .await
    .unwrap();

    let reported = std::sync::Mutex::new(Vec::new());
    let output = host
        .run_action_with_progress(action("progress", &[], None), &|line| {
            reported.lock().unwrap().push(line);
        })
        .await
        .unwrap();
    assert_eq!(output.exit_code, Some(0), "{}", output.stderr);
    assert_eq!(
        *reported.lock().unwrap(),
        [
            "Committing fix 1 of 2",
            "Committing fix 2 of 2",
            "Pushing the branch"
        ]
    );
    let file = PathBuf::from(output.stdout.trim());
    assert!(file.starts_with(fixture.path("plugins")), "{file:?}");
    assert!(
        !file.parent().unwrap().exists(),
        "the progress file and its folder are removed when the action ends"
    );
    host.shutdown().await;
}

/// Writes plugin `name`, which asks for the Forge key, to `source/<name>`: its start command and its
/// `key` action each write the `WANDB_API_KEY` they got, or `none`, to `<state home>/<name>.<start
/// or key>`, and the start command then runs on.
fn key_plugin(fixture: &Fixture, name: &str) -> PathBuf {
    let folder = fixture.path("source").join(name);
    let manifest = json!({
        "manifest_version": 1, "name": name, "title": name, "version": "0.1.0",
        "description": "An invented plugin that writes down its Forge key.",
        "start": ["bin/key", "start"], "prerequisites": [],
        "page": { "entry": "page/index.html", "protocol": 2 }, "settings": "settings.json",
        "actions": [{ "name": "key", "title": "Key", "description": "Writes its key.",
                      "command": ["bin/key", "key"], "confirm": false }],
        "needs": ["forge_key"]
    });
    fs::create_dir_all(folder.join("page")).unwrap();
    fs::write(
        folder.join("prompting-time-plugin.json"),
        manifest.to_string(),
    )
    .unwrap();
    fs::write(folder.join("settings.json"), "{}").unwrap();
    fs::write(folder.join("page/index.html"), "<title>Key</title>").unwrap();
    executable(
        &folder.join("bin/key"),
        &format!(
            "#!/bin/sh\nout=\"$XDG_STATE_HOME/{name}.$1\"\n\
             printf '%s' \"${{WANDB_API_KEY:-none}}\" > \"$out.tmp\" && mv \"$out.tmp\" \"$out\"\n\
             [ \"$1\" != start ] || exec sleep 600\n"
        ),
    );
    folder
}

#[tokio::test]
async fn only_a_plugin_allowed_the_forge_key_gets_it_and_a_change_restarts_it() {
    const KEY: &str = "invented-forge-key";
    let fixture = Fixture::new();
    let key_file = fixture.path("secrets/forge-key");
    prompting_time_core::forge_key::write(&key_file, KEY).unwrap();
    let host = PluginHost::new(PluginHostConfig {
        forge_key_file: Some(key_file),
        ..fixture.config()
    })
    .unwrap();
    for (name, access) in [
        ("keyed", [Need::ForgeKey].into()),
        ("plain", BTreeSet::new()),
    ] {
        let source = PluginSource::Folder {
            path: key_plugin(&fixture, name),
        };
        host.install_asking(source, Some(access)).await.unwrap();
    }
    let got = |file: &str| fs::read_to_string(fixture.path("state").join(file)).ok();
    let started = async |name: &str| {
        let file = format!("{name}.start");
        eventually("the start command wrote its key", || got(&file).is_some()).await;
        let pid = host
            .list()
            .await
            .into_iter()
            .find(|plugin| plugin.manifest.name == name)
            .map(|plugin| plugin.process);
        let Some(PluginProcess::Started { pid }) = pid else {
            panic!("{name} runs: {pid:?}");
        };
        (got(&file).unwrap(), pid)
    };
    let action = async |name: &str| {
        let request = ActionRequest {
            plugin: name.to_owned(),
            action: "key".to_owned(),
            args: Vec::new(),
            confirmed_fingerprint: None,
        };
        assert_eq!(host.run_action(request).await.unwrap().exit_code, Some(0));
        got(&format!("{name}.key")).unwrap()
    };
    let (keyed, pid) = started("keyed").await;
    assert_eq!((keyed.as_str(), action("keyed").await.as_str()), (KEY, KEY));
    assert_eq!(started("plain").await.0, "none");
    assert_eq!(action("plain").await, "none");

    // Taking it back stops the start command, which holds the key, and starts it again without.
    fs::remove_file(fixture.path("state/keyed.start")).unwrap();
    host.remove_access("keyed", Need::ForgeKey).await.unwrap();
    assert!(!alive(pid), "the copy holding the key stopped");
    let (keyed, again) = started("keyed").await;
    assert_ne!(again, pid);
    assert_eq!(
        (keyed.as_str(), action("keyed").await.as_str()),
        ("none", "none")
    );

    fs::remove_file(fixture.path("state/keyed.start")).unwrap();
    host.allow_access("keyed", Need::ForgeKey).await.unwrap();
    assert!(!alive(again));
    assert_eq!(started("keyed").await.0, KEY);
    host.shutdown().await;
}

/// On the Mac, with no key file, a plugin allowed the need gets nothing, not even the
/// `WANDB_API_KEY` of PT's own environment, as when the app starts from a terminal that set it. A
/// test can't safely set a variable in its own process while other tests run, so this one runs
/// itself again with the variable set.
#[tokio::test]
async fn on_the_mac_no_plugin_gets_the_forge_key_from_pts_environment() {
    if std::env::var_os("WANDB_API_KEY").is_none() {
        let run = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "on_the_mac_no_plugin_gets_the_forge_key_from_pts_environment",
            ])
            .env("WANDB_API_KEY", "invented-terminal-key")
            .output_locked()
            .await
            .unwrap();
        let output = String::from_utf8_lossy(&run.stdout);
        assert!(
            run.status.success(),
            "the run with WANDB_API_KEY set failed:\n{output}"
        );
        assert!(output.contains("1 passed"), "{output}");
        return;
    }
    let mac = Fixture::new();
    let host = mac.host();
    let source = PluginSource::Folder {
        path: key_plugin(&mac, "keyed"),
    };
    host.install_asking(source, Some([Need::ForgeKey].into()))
        .await
        .unwrap();
    let file = mac.path("state/keyed.start");
    eventually("the start command wrote its key", || file.exists()).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "none");
    host.shutdown().await;
}
