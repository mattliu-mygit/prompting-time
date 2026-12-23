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

/// The variable eevee-chat marks every agent's environment with (`eevee_chat::AGENT_VAR`).
const AGENT_VAR: &str = "EEVEE_CHAT_AGENT";

/// Runs the test `name` again in a child process of this test binary, with [`AGENT_VAR`] set when
/// `agent` and unset otherwise, unless this process already is that way, and checks that it
/// passes. True when it did, and the caller returns: a test that sets the variable in its own
/// process would change it for the tests running beside it.
fn rerun(name: &str, agent: bool) -> bool {
    if env::var_os(AGENT_VAR).is_some() == agent {
        return false;
    }
    let mut command = Command::new(env::current_exe().unwrap());
    command.args(["--exact", name, "--nocapture"]);
    if agent {
        command.env(AGENT_VAR, "chat-1");
    } else {
        command.env_remove(AGENT_VAR);
    }
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// The arguments `args` after `parse`, or its refusal.
fn parsed(args: &[&str]) -> (Result<Mode, Refusal>, Vec<String>) {
    let mut args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    (confirm::parse(&mut args), args)
}

#[test]
fn parse_takes_the_flag_prompting_time_adds_off_the_end() {
    let hex = confirm::fingerprint(REQUEST);
    let (mode, rest) = parsed(&["--item", "task-1", "--print"]);
    assert_eq!(mode.unwrap(), Mode::Print);
    assert_eq!(rest, ["--item", "task-1"]);
    let (mode, rest) = parsed(&["--item", "task-1", "--expect", &hex]);
    assert_eq!(mode.unwrap(), Mode::Expect(hex.clone()));
    assert_eq!(rest, ["--item", "task-1"]);
    // An option whose value would be the flag is left without one, for the action's parser to refuse.
    let (mode, rest) = parsed(&["--message", "--print"]);
    assert_eq!(mode.unwrap(), Mode::Print);
    assert_eq!(rest, ["--message"]);
}

#[test]
fn parse_refuses_arguments_prompting_time_never_sends() {
    let hex = confirm::fingerprint(REQUEST);
    let upper = hex.to_uppercase();
    for args in [
        vec![],
        vec!["--item", "task-1"],
        vec!["--print", "--item", "task-1"],
        vec!["--expect"],
        vec!["--expect", "abc"],
        vec!["--expect", &hex[..63]],
        vec!["--expect", &upper],
        vec!["--print=yes"],
        vec!["--pri"],
        vec!["--expect", &hex, "--print"],
        vec!["--print", "--print"],
        vec!["--expect=x", "--print"],
        vec!["--print", "--expect", &hex],
    ] {
        let (mode, _) = parsed(&args);
        assert!(
            matches!(mode, Err(Refusal::Arguments(_))),
            "{args:?}: {mode:?}"
        );
    }
}

#[test]
fn print_saves_the_request_and_prints_its_fingerprint_last() {
    let state = tempfile::tempdir().unwrap();
    let file = Path::new("requests/send-task-1.json");
    let mut out = Vec::new();
    let outcome = confirm::confirm(&Mode::Print, REQUEST, state.path(), file, &mut out).unwrap();
    assert_eq!(outcome, Outcome::Printed);
    let saved = state.path().join(file);
    assert_eq!(fs::read_to_string(&saved).unwrap(), REQUEST);
    let out = String::from_utf8(out).unwrap();
    let last = format!("fingerprint: {}", confirm::fingerprint(REQUEST));
    assert_eq!(out, format!("{}\n{last}\n", saved.display()));
}

#[test]
fn expect_runs_only_the_request_the_user_confirmed() {
    if rerun("expect_runs_only_the_request_the_user_confirmed", false) {
        return;
    }
    let state = tempfile::tempdir().unwrap();
    let file = Path::new("send-request.json");
    let confirm = |mode: &Mode, request: &str| {
        confirm::confirm(mode, request, state.path(), file, &mut Vec::new())
    };
    confirm(&Mode::Print, REQUEST).unwrap();
    let confirmed = Mode::Expect(confirm::fingerprint(REQUEST));

    let refusal = confirm(&confirmed, &REQUEST.replace("ready", "merged"));
    assert!(matches!(refusal, Err(Refusal::Changed)), "{refusal:?}");
    assert!(state.path().join(file).exists());

    assert_eq!(confirm(&confirmed, REQUEST).unwrap(), Outcome::Confirmed);
    assert!(!state.path().join(file).exists());
}

#[test]
fn expect_in_a_process_an_agent_started_is_refused() {
    if rerun("expect_in_a_process_an_agent_started_is_refused", true) {
        return;
    }
    let state = tempfile::tempdir().unwrap();
    let file = Path::new("send-request.json");
    let confirm =
        |mode: &Mode| confirm::confirm(mode, REQUEST, state.path(), file, &mut Vec::new());
    // The agent may still show what it would ask for.
    assert_eq!(confirm(&Mode::Print).unwrap(), Outcome::Printed);
    let refusal = confirm(&Mode::Expect(confirm::fingerprint(REQUEST)));
    assert!(
        matches!(refusal, Err(Refusal::StartedByAgent)),
        "{refusal:?}"
    );
    assert!(refusal.unwrap_err().to_string().contains(AGENT_VAR));
    assert!(state.path().join(file).exists());
}

#[test]
fn a_request_file_prompting_time_cant_find_is_refused_before_anything_is_saved() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let spaced = root.path().join("my state");
    for (state, file) in [
        (&state, ""),
        (&state, "../send-request.json"),
        (&state, "requests/../../send-request.json"),
        (&state, "/tmp/send-request.json"),
        (&state, "send request.json"),
        (&state, "send\trequest.json"),
        (&spaced, "send-request.json"),
        (&PathBuf::from("state"), "send-request.json"),
    ] {
        let refusal = confirm::confirm(
            &Mode::Print,
            REQUEST,
            state,
            Path::new(file),
            &mut Vec::new(),
        );
        assert!(
            matches!(refusal, Err(Refusal::RequestFile(_))),
            "{} {file}: {refusal:?}",
            state.display()
        );
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn a_request_over_1_mib_is_refused_before_anything_is_saved() {
    let state = tempfile::tempdir().unwrap();
    let file = Path::new("send-request.json");
    let text = "x".repeat(REQUEST_LIMIT_BYTES + 1);
    let refusal = confirm::confirm(&Mode::Print, &text, state.path(), file, &mut Vec::new());
    assert!(
        matches!(refusal, Err(Refusal::TooLarge { bytes }) if bytes == text.len()),
        "{refusal:?}"
    );
    assert!(!state.path().join(file).exists());
    let text = "x".repeat(REQUEST_LIMIT_BYTES);
    assert!(confirm::confirm(&Mode::Print, &text, state.path(), file, &mut Vec::new()).is_ok());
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
    let status = Status::new(
        Some(agent),
        vec![blocker],
        (0..51).map(item).collect(),
        true,
    );
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["format"], 2);
    assert_eq!(json["items"].as_array().unwrap().len(), MAX_ITEMS);
    assert_eq!(json["items"][49]["id"], "task-49");
    assert_eq!(json["truncated"], true);
    assert_eq!(json["agent"]["dot"], "idle");
    assert_eq!(json["paused"], true);
    let schema = validator(schemas::STATUS_V2);
    assert!(schema.is_valid(&json), "{json}");

    let bare = serde_json::to_value(Status::new(None, Vec::new(), vec![item(1)], false)).unwrap();
    assert_eq!(bare["truncated"], false);
    assert!(bare.get("agent").is_none() && bare.get("paused").is_none());
    assert!(schema.is_valid(&bare), "{bare}");
}
