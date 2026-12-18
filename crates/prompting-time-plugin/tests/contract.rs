// The plugin side of docs/plugin-contract.md as a plugin uses it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command};

use prompting_time_plugin::confirm::{self, Mode, Outcome, REQUEST_LIMIT_BYTES, Refusal};
use prompting_time_plugin::run_lock::{self, TakeError};
use prompting_time_plugin::schemas;
use prompting_time_plugin::status::{Agent, Blocker, Dot, Item, MAX_ITEMS, Status};
use serde_json::Value;

const REQUEST: &str = "{\"method\": \"chat.update\", \"text\": \"PR is ready\"}\n";

#[test]
fn a_fingerprint_is_lowercase_sha256_hex() {
    assert_eq!(
        confirm::fingerprint("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn print_saves_the_request_and_prints_its_fingerprint_last() {
    let state = tempfile::tempdir().unwrap();
    let file = state.path().join("send-request.json");
    let mut out = Vec::new();
    let outcome = confirm::confirm(&file, REQUEST, &Mode::Print, &mut out).unwrap();
    assert_eq!(outcome, Outcome::Printed);
    assert_eq!(fs::read_to_string(&file).unwrap(), REQUEST);
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains(&file.display().to_string()), "{out}");
    let last = format!("fingerprint: {}", confirm::fingerprint(REQUEST));
    assert_eq!(out.lines().last(), Some(last.as_str()));
}

#[test]
fn expect_runs_only_the_request_the_user_confirmed() {
    let state = tempfile::tempdir().unwrap();
    let file = state.path().join("send-request.json");
    confirm::confirm(&file, REQUEST, &Mode::Print, &mut Vec::new()).unwrap();
    let confirmed = Mode::Expect(confirm::fingerprint(REQUEST));

    let changed = REQUEST.replace("ready", "merged");
    let refusal = confirm::confirm(&file, &changed, &confirmed, &mut Vec::new());
    assert!(matches!(refusal, Err(Refusal::Changed)), "{refusal:?}");
    assert!(file.exists());

    let outcome = confirm::confirm(&file, REQUEST, &confirmed, &mut Vec::new()).unwrap();
    assert_eq!(outcome, Outcome::Confirmed);
    assert!(!file.exists());
}

#[test]
fn a_request_over_1_mib_is_refused_before_anything_is_saved() {
    let state = tempfile::tempdir().unwrap();
    let file = state.path().join("send-request.json");
    let text = "x".repeat(REQUEST_LIMIT_BYTES + 1);
    let refusal = confirm::confirm(&file, &text, &Mode::Print, &mut Vec::new());
    assert!(
        matches!(refusal, Err(Refusal::TooLarge { bytes }) if bytes == text.len()),
        "{refusal:?}"
    );
    assert!(!file.exists());
    let text = "x".repeat(REQUEST_LIMIT_BYTES);
    assert!(confirm::confirm(&file, &text, &Mode::Print, &mut Vec::new()).is_ok());
}

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A start program named `fake-run`, which `ps` shows as `/bin/sh <root>/fake-run`.
fn fake_start(root: &Path) -> Killed {
    let script = root.join("fake-run");
    fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    Killed(Command::new(&script).spawn().unwrap())
}

fn lock(state: &Path, pid: &str) {
    fs::create_dir_all(state.join("run.lock")).unwrap();
    fs::write(state.join("run.lock/pid"), pid).unwrap();
}

fn lock_pid(state: &Path) -> String {
    fs::read_to_string(state.join("run.lock/pid"))
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn a_run_lock_is_taken_on_an_empty_folder_and_released_on_drop() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let taken = run_lock::take(&state, "fake-run").unwrap();
    assert_eq!(lock_pid(&state), std::process::id().to_string());
    drop(taken);
    assert!(!state.join("run.lock").exists());
}

#[test]
fn a_stale_run_lock_is_taken_over() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();

    let mut ended = Command::new("/usr/bin/true").spawn().unwrap();
    ended.wait().unwrap();
    lock(state, &ended.id().to_string());
    drop(run_lock::take(state, "fake-run").expect("a lock naming an ended process"));

    let other = Killed(Command::new("/bin/sleep").arg("30").spawn().unwrap());
    lock(state, &other.0.id().to_string());
    let taken = run_lock::take(state, "fake-run").expect("a lock naming another program");
    assert_eq!(lock_pid(state), std::process::id().to_string());
    drop(taken);

    fs::create_dir(state.join("run.lock")).unwrap();
    drop(run_lock::take(state, "fake-run").expect("a lock left without a pid"));
}

#[test]
fn a_run_lock_held_by_the_live_start_program_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let start = fake_start(root.path());
    let pid = start.0.id();
    lock(&state, &pid.to_string());
    assert_eq!(run_lock::holder(&state, "fake-run"), Some(pid));
    assert_eq!(run_lock::holder(&state, "other-run"), None);
    let refusal = run_lock::take(&state, "fake-run");
    assert!(
        matches!(refusal, Err(TakeError::Held(held)) if held == pid),
        "{refusal:?}"
    );
    assert_eq!(lock_pid(&state), pid.to_string());
}

#[test]
fn dropping_a_run_lock_another_process_took_leaves_it() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let taken = run_lock::take(state, "fake-run").unwrap();
    fs::write(state.join("run.lock/pid"), "4242\n").unwrap();
    drop(taken);
    assert_eq!(lock_pid(state), "4242");
}

fn item(n: usize) -> Item {
    Item {
        id: format!("task-{n}"),
        group: "ready".into(),
        title: format!("Swap 1 Devin link in message {n}"),
        detail: None,
        dot: Dot::Attention,
        project: None,
        updated_at: "2026-12-18T13:40:00-08:00".into(),
        route: format!("/tasks/task-{n}"),
        actions: vec!["send".into(), "skip".into()],
    }
}

fn validator(schema: &str) -> jsonschema::Validator {
    jsonschema::validator_for(&serde_json::from_str::<Value>(schema).unwrap()).unwrap()
}

#[test]
fn a_status_keeps_50_items_and_fits_the_schema() {
    let agent = Agent {
        words: "Polling every 10 min".into(),
        dot: Dot::Idle,
    };
    let blocker = Blocker {
        id: "signed-out".into(),
        title: "Sign in to Slack".into(),
        dot: Dot::Error,
        route: "/".into(),
        action: Some("sign-in".into()),
    };
    let mut status = Status::new(Some(agent), vec![blocker], (0..51).map(item).collect());
    status.paused = Some(true);
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["format"], 2);
    assert_eq!(json["items"].as_array().unwrap().len(), MAX_ITEMS);
    assert_eq!(json["items"][49]["id"], "task-49");
    assert_eq!(json["truncated"], true);
    assert_eq!(json["agent"]["dot"], "idle");
    assert_eq!(json["paused"], true);
    let schema = validator(schemas::STATUS_V2);
    assert!(schema.is_valid(&json), "{json}");

    let bare = serde_json::to_value(Status::new(None, Vec::new(), vec![item(1)])).unwrap();
    assert_eq!(bare["truncated"], false);
    assert!(bare.get("agent").is_none() && bare.get("paused").is_none());
    assert!(schema.is_valid(&bare), "{bare}");
}

#[test]
fn the_manifest_schema_is_bundled() {
    let schema = validator(schemas::MANIFEST);
    assert!(!schema.is_valid(&serde_json::json!({ "name": "rotom" })));
}
