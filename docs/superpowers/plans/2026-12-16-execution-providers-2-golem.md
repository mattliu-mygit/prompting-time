# Execution providers, plan 2: Golem's experiment calls on a provider

> **Tasks 4–5 superseded** by `2026-12-17-eevee-3-golem.md` (Tasks 4–5 there). Tasks 1–3 were built on branch `execution-providers` in `~/golem-ep`; their provider code moves into eevee.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Golem runs an experiment's draft, judge, and tool-using calls on the provider the execution-providers config names for each kind, and locally, exactly as today, when it names none.

**Architecture:** Golem depends on plan 1's `execution-provider` crate and starts one provider process per daemon. Draft and judge calls get a `Runner` seam in `crates/eval/src/judges/cli.rs`: the local runner is today's `run_process`; the provider runner mirrors the call's folder into an environment made from a warm snapshot, runs the same command line there, and copies the answer back. Tool-using calls get a provider-backed `Source` and `Machine` beside the Smol ones in `crates/golem/src/experiments/vm.rs`.

**Tech Stack:** Rust (Golem's workspace), `execution-provider` with its `fake` feature for tests.

**Spec:** `~/repos/prompting-time/docs/superpowers/specs/2026-12-16-execution-providers-design.md` (Phase 1). Depends on plan 1.

## Global Constraints

- Job names in the config: `[golem] draft_calls`, `judge_calls`, `tool_calls`; images: `[golem] calls_image` (draft and judge calls) and `tools_image` (tool-using calls), each a registry reference, required when its jobs run on a provider.
- A job configured to a provider that fails `initialize` or `check`, or lacks a needed capability (`snapshots`, and `network_allowlist` for every kind), fails the experiment's start with the provider's reason. Golem never falls back to local silently.
- Logins reach environments only as provider secrets, never in an `exec` environment or a file Golem puts: `CLAUDE_CODE_OAUTH_TOKEN` (Claude), `CODEX_AUTH_JSON` (the text of Codex's `auth.json`), `DEVIN_CREDS` (the text of Devin's `credentials.toml`), `CURSOR_API_KEY` (Cursor). Matt adds them to his Forge team.
- Each environment allows only its CLI's hosts: Claude `api.anthropic.com`; Codex `api.openai.com`, `chatgpt.com`; Devin `api.devin.ai`, `app.devin.ai`, plus the servers its local login names in `api_server_url`, `devin_webapp_host`, `devin_api_url` (as `vm::allowed_hosts` does today); Cursor `api2.cursor.sh`, `api2direct.cursor.sh`. All but Devin's are unverified until Task 5's live run.
- Every environment carries labels `owner` (Golem's existing owner tag for the run database, `smol::machine::owner_tag`, made `pub(crate)`), `product=golem`, `experiment=<id>`, `kind=<draft|judge|tool>`. Lifetimes: warm environments the experiment's whole time limit plus 30 minutes, capped at 24 hours; call environments the call's timeout plus 5 minutes.
- Local runs keep today's code paths and pass every existing test unchanged.
- Golem's gates (`AGENTS.md`) pass after every task.

## Review Focus

- A provider that dies mid-experiment: in-flight calls fail as retryable errors and resume reruns them, as a failed CLI call does today; the experiment doesn't hang. Test in Task 2.
- Cancelling an experiment while calls run on a provider: every call environment and warm environment is deleted within the cancel's usual time. Test in Task 3.
- A daemon killed with environments still running: the next daemon's start deletes them, and only its own `owner`'s. Test in Task 4.
- A config naming a provider for `tool_calls` with no `tools_image`: refused at start, naming the setting. Test in Task 1.
- A Devin draft whose transcript export is large: it comes back whole, as the ATIF transcript does locally. Test in Task 2.

---

### Task 1: Dependency, config, and the daemon's provider

**Files:**
- Modify: `crates/golem/Cargo.toml` (`execution-provider = { path = "../../../repos/rust-eevee/crates/execution-provider" }` until Matt pushes that repo, then a `git` dependency pinned by `rev`; dev-dependency with `features = ["fake"]`)
- Create: `crates/golem/src/bin/golem-fake-provider.rs` (calls `execution_provider::fake::serve` with `$FAKE_PROVIDER_STATE`; `scripts/build-release` keeps shipping only `golem`)
- Create: `crates/golem/src/experiments/placement.rs`
- Modify: `crates/golem/src/experiments/execute.rs` (check placement when an experiment starts)
- Test: `crates/golem/tests/placement.rs`

**Interfaces:**
- Produces, in `experiments::placement`:
  - `enum Kind { Draft, Judge, Tool }` with `fn config_key(self) -> &'static str` (`draft_calls`, `judge_calls`, `tool_calls`).
  - `struct Placement { provider: Arc<execution_provider::client::Provider>, image: String }`.
  - `fn placements(plan: &Plan) -> Result<BTreeMap<Kind, Placement>, String>`: loads `execution_provider::config::Config`, and for each kind the plan uses whose job names a provider, spawns that provider once (shared across kinds naming the same one), checks capabilities and `check()`, and reads the image setting. An error names the setting or the provider's reason.

- [ ] **Step 1: Write the failing tests** in `tests/placement.rs`, running the `golem` binary with `EXECUTION_PROVIDERS_CONFIG` pointing at a temporary config whose provider command is `golem-fake-provider` (`env!("CARGO_BIN_EXE_golem-fake-provider")`):
  - `an_experiment_whose_tool_calls_name_a_provider_without_an_image_fails_at_start_naming_tools_image`.
  - `a_provider_lacking_snapshots_fails_the_start_with_its_name`, with `FAKE_PROVIDER_CAPABILITIES={"snapshots":false}`.
  - `with_no_config_every_call_runs_locally_as_before`: an existing local experiment test's flow still passes with `EXECUTION_PROVIDERS_CONFIG` unset.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --locked -p golem --test placement`
  Expected: FAIL.
- [ ] **Step 3: Implement `placement.rs`** and call `placements` where `execute.rs` builds its clients and `Sandbox` (around `let sandbox = runtime.as_ref().map(Sandbox::from_runtime)`), failing the start with the error as the experiment's failure reason.
- [ ] **Step 4: Run Golem's gates**
  Run: `cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked`
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(experiments): read where each kind of call runs from the execution-providers config`.

### Task 2: Draft and judge calls on a provider

**Files:**
- Modify: `crates/eval/src/judges/cli.rs` (the `Runner` seam; `prepare_env` without login links in provider mode)
- Create: `crates/golem/src/experiments/remote_calls.rs`
- Create: `sandbox/calls.Dockerfile` (Debian slim with `claude`, `codex`, `devin`, Cursor's `agent`, `python3`, at pinned versions; README section on building and pushing it)
- Modify: `crates/golem/src/experiments/execute.rs` (give each `CliJudge` the runner for its kind)
- Test: `crates/eval/tests/runner.rs`, `crates/golem/tests/remote_calls.rs`

**Interfaces:**
- Produces, in `golem_eval::judges::cli`:
  - `pub struct AttemptSpec { pub argv: Vec<String>, pub stdin: String, pub cwd: PathBuf, pub env: BTreeMap<String, String>, pub root: PathBuf, pub outputs: Vec<PathBuf> }`: `root` is the call's own folder, every file the command reads is under it, and `outputs` are the files the caller reads afterwards (Devin's export).
  - `pub trait Runner: Send + Sync { fn run(&self, spec: &AttemptSpec, timeout: f64, cancel: &AtomicBool) -> Result<(String, String, i32), CliError>; fn logins_by_secret(&self) -> bool; }`.
  - `pub struct LocalRunner;` (today's `run_process`; `logins_by_secret` false).
  - `CliJudge::with_runner(provider: Provider, runner: Arc<dyn Runner>) -> CliJudge`; `CliJudge::new` keeps using `LocalRunner`.
  - When `logins_by_secret()` is true, `Paths` are rooted at a fresh `/tmp/golem-calls/<random>` (the same absolute path on the Mac and in the environment), `prepare_env` links no stored login, and the attempt's first command line is prefixed by the provider's login preamble: Codex writes `$CODEX_HOME/auth.json` from `CODEX_AUTH_JSON` (umask 077); Devin writes its credentials file from `DEVIN_CREDS` (vm.rs's `LOGIN_SCRIPT` lines); Claude and Cursor read their variables directly.
- Produces, in `experiments::remote_calls`: `ProviderRunner::new(placement: &Placement, provider: Provider, labels: BTreeMap<String, String>) -> ProviderRunner`, implementing `Runner`: on first use creates the CLI's warm environment from `calls_image` with the CLI's hosts and login secret, snapshots it, and deletes it; each `run` creates an environment from that snapshot, `put`s a tar of `spec.root` at the same path, `exec`s `spec.argv` with `stdin`, `cwd`, `env`, and `timeout`, `get`s each of `spec.outputs` into the Mac's `spec.root`, then deletes the environment (always, also on error and cancel). Provider errors map to `CliError`: `command_timeout` to the timeout error, `no_response` and `quota` to a retryable process error naming the provider, `auth` and `invalid` to a non-retryable one. Dropping it deletes the snapshot.

- [ ] **Step 1: Write the failing tests:**
  - `crates/eval/tests/runner.rs` `a_judge_call_runs_through_the_runner_it_was_given`: a recording `Runner` double; `CliJudge::with_runner(Provider::Claude, double).chat_json(...)` passes the same argv as the local path would and returns the double's stdout parsed.
  - `crates/eval/tests/runner.rs` `with_logins_by_secret_no_stored_login_is_linked_and_codex_writes_its_auth_from_the_secret`: the recorded `AttemptSpec` has no symlink under `root`, and its argv starts with the Codex preamble.
  - `crates/golem/tests/remote_calls.rs` `a_draft_and_a_judge_run_in_fake_provider_environments_and_leave_none`: an experiment with one draft step (Devin, through a stand-in `devin` CLI on the fake's `PATH` that writes an export) and one judge step runs with both kinds on `golem-fake-provider`; it succeeds, its ATIF transcript is in `transcripts/`, and the fake's state has no environments or snapshots left.
  - `crates/golem/tests/remote_calls.rs` `a_provider_that_dies_mid_call_fails_the_call_retryably_and_resume_reruns_it`: kill the fake during the draft; the experiment records a retryable failure; `experiment-resume` with a live fake completes it.
  - `crates/golem/tests/remote_calls.rs` `a_large_devin_export_comes_back_whole`: the stand-in writes a 20 MiB export; the transcript's size matches.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --locked -p golem-eval --test runner && cargo test --locked -p golem --test remote_calls`
  Expected: FAIL.
- [ ] **Step 3: Implement the seam in `cli.rs`** (move `run_process`'s call site behind `Runner`; build `AttemptSpec` from `Attempt`), then `remote_calls.rs`, then pass `ProviderRunner`s from `execute.rs` for the kinds with a placement.
- [ ] **Step 4: Run Golem's gates**, including the golden fixtures (`cli-providers-golden.json` must not change: the local argv is unchanged).
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(experiments): run draft and judge calls on a provider`.

### Task 3: Tool-using calls on a provider

**Files:**
- Create: `crates/golem/src/experiments/remote_machine.rs`
- Create: `sandbox/tools.Dockerfile` (the Smol runtime's guest contents as a container image: Debian slim with `devin` in `~/.local/bin`)
- Modify: `crates/golem/src/experiments/vm.rs` (a `Sandbox` constructor for a placement; the login written from the environment's secret instead of an `exec` variable)
- Test: `crates/golem/tests/remote_tools.rs`

**Interfaces:**
- Consumes: `vm::Source`, `vm::Factory`, `smol::machine::{Machine, ExecOptions, ExecResult, ExecError, MachineSpec}`.
- Produces:
  - `remote_machine::ProviderSource` implementing `vm::Source`: created by a `vm::Factory` that `create`s an environment from `tools_image` with network `allow` = `spec.allow_hosts`, secret `DEVIN_CREDS`, and `spec.volumes` each `put` read-only at its guest path (a tar of the host folder, then `chmod -R a-w` in the environment), then `snapshot`s it; `branch` creates an environment from the snapshot.
  - `remote_machine::ProviderMachine` implementing `Machine`: `write_file` as a one-file tar `put` with the mode; `exec` through the client with `ExecOptions`' env, folder, and timeout, polling `cancelled`; `read_file` as a `get` unpacked to one file; `delete` deletes the environment.
  - `Sandbox::from_placement(placement: &Placement, runtime: &SandboxRuntime) -> Sandbox`: the runtime's timeout and guest env, the provider factory, and `login` still read from the Mac for `allowed_hosts` and transcript redaction, with `login_by_secret: true`, so `vm::agent` runs `LOGIN_SCRIPT` with no `DEVIN_CREDS` in its exec env.

- [ ] **Step 1: Write the failing tests** in `tests/remote_tools.rs` with `golem-fake-provider` and a stand-in `devin` that writes `/out/answer.json`:
  - `a_tool_using_call_runs_in_a_branch_of_the_warm_environment_and_reads_only_its_files`: the call's answer comes back; the stand-in finds `/in/items/<id>.json` and `/skill/SKILL.md` and no other item's file.
  - `the_login_never_appears_in_an_exec_environment`: the fake records each `exec`'s env; none holds `DEVIN_CREDS`, and the environment's secrets list does.
  - `cancelling_an_experiment_deletes_every_environment_and_snapshot`: cancel during the call; within 10 seconds the fake's state has none.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --locked -p golem --test remote_tools`
  Expected: FAIL.
- [ ] **Step 3: Implement `remote_machine.rs` and `Sandbox::from_placement`**, and use it in `execute.rs` when `tool_calls` has a placement.
- [ ] **Step 4: Run Golem's gates**
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(experiments): run tool-using calls on a provider`.

### Task 4: Leftover sweep, estimates, and docs

**Files:**
- Modify: `crates/golem/src/daemon.rs` (beside `remove_leftover_machines`), `crates/golem/src/experiments/cost.rs`, `specs/DESIGN.md` (Parts: where calls run), `README.md`, `AGENTS.md` (the fake provider binary and the config file in tests)
- Test: `crates/golem/tests/remote_sweep.rs`

**Interfaces:**
- Produces: `daemon::remove_leftover_environments()`: for each provider the config names for any Golem kind, `list` by `{owner: <this database's tag>, product: golem}` and `delete` each, logging failures without stopping the daemon's start. The experiment estimate's text says which kinds run on which provider ("drafts and judges on coreweave"), with no dollar figure for sandbox time.

- [ ] **Step 1: Write the failing tests:** `a_daemon_start_deletes_its_own_leftover_environments_and_not_another_owners` (create two environments in the fake with this owner and one with another; start the daemon; after it logs "serving", only the other owner's remains), and `the_estimate_names_where_each_kind_runs`.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --locked -p golem --test remote_sweep`
  Expected: FAIL.
- [ ] **Step 3: Implement**, and update the docs.
- [ ] **Step 4: Run Golem's gates**, page gates included.
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(daemon): sweep leftover provider environments at start`.

### Task 5: Live run on CoreWeave (with Matt)

- [ ] **Step 1: Matt builds and pushes the two images** from `sandbox/*.Dockerfile` to a registry he picks, and adds the four login secrets to his Forge team.
- [ ] **Step 2: Configure** `~/.config/execution-providers/config.toml` with the CoreWeave provider from plan 1, `[golem] draft_calls = judge_calls = tool_calls = "coreweave"`, and both images.
- [ ] **Step 3: Run a two-item experiment** with one Claude draft, one Devin tool-using draft, and one Codex judge. Expected: it completes; transcripts are present; `coreweave-provider list --label product=golem` prints nothing afterwards. Any host a CLI needed beyond the Global Constraints list shows as a DNS or connection failure in the call's error: add it to the list in code and docs, and rerun.
- [ ] **Step 4: Record the measured create-to-ready time and a judge call's wall time** in `specs/DESIGN.md`, so Matt can decide whether judges default to a provider; commit `docs: measured provider call times`.
