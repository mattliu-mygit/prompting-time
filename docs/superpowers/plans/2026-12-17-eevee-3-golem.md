# eevee plan 3: Golem moves onto eevee

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Golem's experiment calls (draft, judge, tool-using) and its chat run through eevee, locally and on providers, with no change in behavior; then the leftover sweep and the live CoreWeave run from the execution providers plan.

**Architecture:** Golem keeps its plans, prompts, run database, transcripts folder, and page. `golem_eval::judges::cli`'s per-CLI command building, login linking, isolation, stream parsing, and ATIF conversion are replaced by `eevee::run_once` with `Level::None`; `experiments/remote_calls.rs` and `remote_machine.rs` are replaced by eevee provider runs (`Level::None` for draft and judge, `Level::Full` for tool calls); the chat's ACP client is replaced by `eevee::Session`. Local tool-using calls keep running in Smol microVMs through Golem's own `vm` code.

**Tech Stack:** Rust (Golem), `eevee` and `eevee-sandbox` (path dependencies on `~/repos/rust-eevee` until it is pushed).

**Specs:** `~/repos/rust-eevee/docs/superpowers/specs/2026-12-17-eevee-agent-layer-design.md`; `docs/superpowers/specs/2026-12-16-execution-providers-design.md` (Golem's jobs). Depends on eevee plans 1 and 2. Replaces Tasks 4–5 of `2026-12-16-execution-providers-2-golem.md`.

## Global Constraints

- Work in `~/golem-ep` on branch `execution-providers`; never in `~/golem`.
- Behavior doesn't change: every existing Golem test passes unchanged, including `cli-providers-golden.json` and the ATIF goldens (moved into eevee by eevee plan 1; Golem keeps a test that its calls produce the same argv and trajectories).
- Golem's chat keeps each preset's exact command: `devin acp`, `agent acp`, and the pinned `npx -y @agentclientprotocol/claude-agent-acp@0.114.0` and `codex-acp@2.12.1` (as `Agent::Acp`), until a separate decision moves the claude and codex presets to eevee's native sessions.
- Config jobs `[golem] draft_calls`, `judge_calls`, `tool_calls`; images `[golem] calls_image`, `tools_image`; placements require `network_allowlist` (all kinds) and `stdin` (draft, judge) as today.
- Labels `owner`, `product=golem`, `experiment=<id>`, `kind=<draft|judge|tool>`, `job=<config key>`.
- Golem's gates (`AGENTS.md`) pass after every task.

---

### Task 1: Draft and judge calls through `run_once`

**Files:**
- Modify: `crates/eval/src/judges/cli.rs` (`CliJudge` builds an `eevee::RunSpec` and calls `run_once`; delete the command builders, `prepare_env`, `Paths`, login preambles, `Runner`/`LocalRunner`, and the process runner that eevee now owns), `crates/eval/src/judges/atif.rs` (re-export eevee's), `crates/golem/src/experiments/execute.rs` (pass a `Placement::Provider` built from `placement::Placement` for placed kinds), `crates/golem/src/experiments/placement.rs` (produce `eevee::ProviderPlacement`)
- Delete: `crates/golem/src/experiments/remote_calls.rs` (eevee plan 2 holds it now)
- Test: the existing `crates/eval/tests/*` and `crates/golem/tests/{remote_calls,placement,experiments}.rs`, unchanged except imports

**Interfaces:**
- Consumes: `eevee::{run_once, RunSpec, Agent, Profile, Level, Placement, ProviderPlacement, Login, Outcome, Error}`.
- `CliError` stays Golem's; map `eevee::Error` kinds: `Timeout` → the existing timeout error (exit -9 with `timed_out_stderr`), `Sandbox(no_response|quota)` after eevee's retries → `retryable_process_error`, `Cancelled` → `CliError::Cancelled`, others → `process_error`.

- [ ] **Step 1:** Record the baseline: `cargo test --locked 2>&1 | grep "test result"`.
- [ ] **Step 2:** Replace the internals; run the eval and golem tests until every count matches the baseline.
- [ ] **Step 3:** Gates; commit `refactor(experiments): draft and judge calls run through eevee`.

### Task 2: Tool-using calls on a provider through eevee

**Files:**
- Modify: `crates/golem/src/experiments/vm.rs` (`Sandbox::from_placement` builds an `eevee` `Level::Full` run: inputs `/in/items/<id>.json` and `/skill` as read-only additions, outputs `/out/answer.json` and the transcript), `execute.rs`
- Delete: `crates/golem/src/experiments/remote_machine.rs`
- Test: `crates/golem/tests/remote_tools.rs`, unchanged except imports

- [ ] **Step 1:** Baseline as in Task 1.
- [ ] **Step 2:** Replace; local Smol tool calls untouched.
- [ ] **Step 3:** Gates; commit `refactor(experiments): tool-using calls on a provider run through eevee`.

### Task 3: The chat through `eevee::Session`

**Files:**
- Modify: `crates/golem/src/chat/host.rs` and `chat/mod.rs` (start, resume, turns, steer, approvals, questions, cancel through `eevee::Session`; Golem keeps its database rows, queue, and page events, mapping `eevee::Event` onto them), `chat/harness.rs` (presets become `eevee::Agent` values with the exact commands above)
- Delete: `crates/golem/src/chat/acp.rs`
- Test: the existing chat tests with `tests/fixtures/fake-acp-harness`, unchanged

- [ ] **Step 1:** Baseline.
- [ ] **Step 2:** Replace.
- [ ] **Step 3:** Gates (page gates too); commit `refactor(chat): run the chat's agent through eevee`.

### Task 4: Leftover sweep and estimates

(From the execution providers Golem plan, Task 4.)

**Files:** `crates/golem/src/daemon.rs` (beside `remove_leftover_machines`), `crates/golem/src/experiments/cost.rs`, `specs/DESIGN.md`, `README.md`, `AGENTS.md`; test `crates/golem/tests/remote_sweep.rs`.

**Interfaces:**
- `daemon::remove_leftover_environments()`: for each provider the config names for any Golem kind, `list` by `{owner: <this database's tag>, product: golem}` and `delete` each, logging failures without stopping the daemon's start. The estimate's text says which kinds run where ("drafts and judges on coreweave"), with no dollar figure for sandbox time.

- [ ] **Step 1: Write the failing tests:** `a_daemon_start_deletes_its_own_leftover_environments_and_not_another_owners`, `the_estimate_names_where_each_kind_runs`.
- [ ] **Step 2:** Run `cargo test --locked -p golem --test remote_sweep`; expect FAIL.
- [ ] **Step 3:** Implement; update the docs (where calls run; the eevee dependency; the fake provider binary and `EEVEE_CONFIG` in tests).
- [ ] **Step 4:** Gates; commit `feat(daemon): sweep leftover provider environments at start`.

### Task 5: Live run on CoreWeave (with the owner)

(From the execution providers Golem plan, Task 5; needs eevee plan 1's CoreWeave live conformance first.)

- [ ] **Step 1:** The owner builds and pushes the two images from `sandbox/*.Dockerfile` to a registry they pick, and adds the four login secrets to their Forge team.
- [ ] **Step 2:** Configure `~/.config/eevee/config.toml` with the CoreWeave provider, `[golem] draft_calls = judge_calls = tool_calls = "coreweave"`, and both images.
- [ ] **Step 3:** Run a two-item experiment with one Claude draft, one Devin tool-using draft, and one Codex judge. Expected: it completes; transcripts are present; `coreweave-provider list --label product=golem` prints nothing afterwards. A host a CLI needed beyond eevee's list shows as a connection failure: add it to eevee's registry and rerun.
- [ ] **Step 4:** Record the measured create-to-ready time and a judge call's wall time in `specs/DESIGN.md`; commit `docs: measured provider call times`.
