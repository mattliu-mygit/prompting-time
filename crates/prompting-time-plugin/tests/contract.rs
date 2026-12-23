// The plugin side of docs/plugin-contract.md as a plugin uses it.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs};

use prompting_time_plugin::confirm::{self, Mode, Outcome, REQUEST_LIMIT_BYTES, Refusal};
use prompting_time_plugin::run_lock::{self, Taken};
use prompting_time_plugin::status::{Agent, Blocker, Dot, Item, MAX_ITEMS, Status};
use prompting_time_plugin::{RUN_LOCK, schemas};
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

/// A lock as a start command written in another language leaves it.
fn lock(state: &Path, pid: &str) {
    fs::create_dir_all(state.join(RUN_LOCK)).unwrap();
    fs::write(state.join(RUN_LOCK).join("pid"), pid).unwrap();
}

/// The pid Prompting Time reads.
fn lock_pid(state: &Path) -> String {
    fs::read_to_string(state.join(RUN_LOCK).join("pid"))
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn a_run_lock_is_taken_where_prompting_time_reads_it_and_released_on_drop() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let taken = run_lock::take(&state, RUN_LOCK, "fake-run", |_| Ok(())).unwrap();
    assert_eq!(lock_pid(&state), std::process::id().to_string());
    drop(taken);
    assert!(!state.join(RUN_LOCK).exists());
}

#[test]
fn a_run_lock_whose_process_ended_is_taken_over() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path();
    let mut ended = Command::new("/usr/bin/true").spawn().unwrap();
    ended.wait().unwrap();
    lock(state, &ended.id().to_string());
    let taken = run_lock::take(state, RUN_LOCK, "fake-run", |_| Ok(())).unwrap();
    assert_eq!(lock_pid(state), std::process::id().to_string());
    drop(taken);
}

#[test]
fn a_run_lock_held_by_the_live_start_program_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let start = fake_start(root.path());
    let pid = start.0.id();
    lock(&state, &pid.to_string());
    assert_eq!(run_lock::holder(&state, RUN_LOCK, "fake-run"), Some(pid));
    assert_eq!(run_lock::holder(&state, RUN_LOCK, "other-run"), None);
    let refusal = run_lock::take(&state, RUN_LOCK, "fake-run", |_| Ok(()));
    assert!(
        matches!(refusal, Err(Taken::Held { pid: held }) if held == pid),
        "{refusal:?}"
    );
    assert_eq!(lock_pid(&state), pid.to_string());
}

/// The variable naming a child taker's folder, where it is told to go on and writes its result
/// ([`start_command_in_a_child_process`]).
const TAKER: &str = "PROMPTING_TIME_PLUGIN_TAKER";
/// The variable naming a child taker's state folder.
const TAKER_STATE: &str = "PROMPTING_TIME_PLUGIN_TAKER_STATE";

/// The start program the child takers run: this test binary, as `ps` shows it.
fn this_program() -> String {
    let exe = std::env::current_exe().unwrap();
    exe.file_name().unwrap().to_string_lossy().into_owned()
}

/// Waits for `path`, failing after 30 s.
fn wait_for(path: &Path) {
    let until = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < until, "{} never came", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A start command in a child process of this test binary, taking the run lock in `state`; told
/// what to do through files in `control`. It says `filling` once it has made the lock's folder,
/// waits there for `go`, writes `result`, and holds the lock until `done`.
fn start_taker(state: &Path, control: &Path) -> Killed {
    fs::create_dir_all(control).unwrap();
    Killed(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "start_command_in_a_child_process", "--nocapture"])
            .env_clear()
            .env(TAKER, control)
            .env(TAKER_STATE, state)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

#[test]
fn start_command_in_a_child_process() {
    let (Some(control), Some(state)) = (env::var_os(TAKER), env::var_os(TAKER_STATE)) else {
        return;
    };
    let (control, state) = (PathBuf::from(control), PathBuf::from(state));
    let taken = run_lock::take(&state, RUN_LOCK, &this_program(), |_| {
        fs::write(control.join("filling"), "")?;
        wait_for(&control.join("go"));
        Ok(())
    });
    let result = match &taken {
        Ok(_) => "taken".to_owned(),
        Err(Taken::Held { pid }) => format!("held {pid}"),
        Err(Taken::Io(error)) => error.to_string(),
    };
    fs::write(control.join("result"), result).unwrap();
    wait_for(&control.join("done"));
}

#[test]
fn two_start_commands_on_one_stale_lock_leave_one_holder() {
    // A lock a start command was killed while making: its folder, but no pid. The first copy takes
    // it over and, while it makes the new lock, a second copy finds a lock without a pid too.
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    fs::create_dir_all(state.join(RUN_LOCK)).unwrap();
    let (first, second) = (root.path().join("first"), root.path().join("second"));
    let first_taker = start_taker(&state, &first);
    wait_for(&first.join("filling"));
    let second_taker = start_taker(&state, &second);
    // Longer than the second copy needs to take a lock it found without a pid, were nothing to stop it.
    std::thread::sleep(Duration::from_millis(1500));
    for control in [&first, &second] {
        fs::write(control.join("go"), "").unwrap();
    }
    let result = |control: &Path| {
        wait_for(&control.join("result"));
        fs::read_to_string(control.join("result")).unwrap()
    };
    assert_eq!(result(&first), "taken");
    assert_eq!(result(&second), format!("held {}", first_taker.0.id()));
    assert_eq!(lock_pid(&state), first_taker.0.id().to_string());
    for control in [&first, &second] {
        fs::write(control.join("done"), "").unwrap();
    }
    drop((first_taker, second_taker));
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
