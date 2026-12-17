# eevee plan 4: Whooper moves onto eevee, and reviews on a provider

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Whooper's reviews, polls, and asks run their agents through eevee with no change in behavior; then a review of a repo configured to a provider runs its agent steps in provider environments prepared by a setup environment that alone holds the setup secrets.

**Architecture:** Whooper keeps rounds, GitHub reads (its broker), checkouts, run folders, posting, and the page. `src/agent/{claude,codex,devin,devin_clean}.rs`'s command building, environment sealing, and stream handling become `eevee::run_once` calls, each job a (level, shared settings, the CLI's own options) triple that eevee plan 1 Tasks 4-5 already pin against today's command lines (Slack denials are each CLI's deny option), and the broker's variables and `gh` shim as additions; `resume` carries an ask's session. On a provider, Whooper (on the Mac) creates a setup environment with `eevee-sandbox`, puts a git bundle and runs the checkouts and the repo's `setup` command there, snapshots `/workspace`, deletes it; each agent step is then an eevee provider run from that snapshot, which first runs the repo's `start` command (databases), and reaches the Mac's broker through an eevee socket bridge.

**Tech Stack:** Rust (Whooper), `eevee`, `eevee-sandbox` (fake feature for tests).

**Specs:** `~/repos/rust-eevee/docs/superpowers/specs/2026-12-17-eevee-agent-layer-design.md`; `docs/superpowers/specs/2026-12-16-execution-providers-design.md` (Phase 2, Whooper). Depends on eevee plans 1 and 2. Replaces `2026-12-16-execution-providers-3-whooper.md`.

## Global Constraints

- Work in a Whooper worktree `~/whooper-eevee` on branch `eevee` off `master`; never in `~/whooper-public-contract` (the copy Prompting Time runs).
- Behavior doesn't change for local jobs: every existing unit and black-box test passes unchanged after Tasks 2–3.
- Whooper's rules stay: no agent gets a GitHub credential; GitHub reads go through the broker's allowlist; asks never run in bypass or dangerous modes (`Level::Auto`, never `Full`).
- Config jobs `[whooper] review`, `ask`, `swarm`; this plan moves `review` to providers; `ask` and `swarm` on a provider are refused with "runs locally only for now".
- A repo's environment file, named by `[repos."org/name"] environment` in Whooper's config (relative to Whooper's config folder): `{"image": "...", "setup": "<command>", "setup_secrets": ["..."], "setup_network": <Network>, "start": "<command>", "review_network": <Network>}`. A review of a repo on a provider without one is refused at start, naming the repo and the setting.
- `setup_secrets` exist only in the setup environment; review environments hold only the agent's login secret. Caches the setup writes must live under `/workspace` (the snapshot keeps only the workdir); the setup log warns when `GOMODCACHE` or `npm_config_cache` points elsewhere.
- Labels `owner` (a hash of Whooper's state folder), `product=whooper`, `run=<run id>`, `phase=<setup|review>`, `job=review`. `whooper stop`, a review's time limit, and Prompting Time's Stop delete the review's environments within 30 seconds.

---

### Task 1: eevee additions Whooper needs

In `~/repos/rust-eevee` (its gates; commit there).

**Files:** `crates/eevee/src/spec.rs`, `src/provider/run.rs`, `src/provider/bridge.rs`, `crates/eevee/tests/provider_bridge.rs`, `crates/eevee/tests/provider_snapshot.rs`

**Interfaces:**
- `ProviderPlacement.from_snapshot: Option<String>` (create from that snapshot) and `RunSpec.before: Vec<String>` (shell commands run in the environment, in order, before the agent, with the run's environment minus the login variable; a non-zero exit fails the run with `Failed` quoting the last 4 KiB of their redacted output).
- `Additions.sockets: Vec<SocketBridge>`, `struct SocketBridge { env_path: String, local_path: PathBuf }`: on a provider, eevee runs a relay in the environment (a perl script using core modules only) that listens on `env_path` and carries each connection's bytes over one long-running exec's stdin and stdout to a fresh connection to `local_path` on the Mac, multiplexed with a small frame header (connection id, kind, length). Locally, a bridge is a no-op and the variable names the local socket.

- [ ] **Step 1: Write the failing tests:** `a_run_from_a_snapshot_sees_the_setup_files`; `before_commands_run_first_and_a_failing_one_fails_the_run`; `a_socket_bridge_carries_two_concurrent_connections_both_ways` (a Mac echo server; two clients in the environment); `a_bridge_survives_large_frames` (1 MiB each way).
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Gates; commit `feat(eevee): runs from a snapshot, before commands, and socket bridges`.

### Task 1b: Choosing a review's permission level

Decision (owner, 2026-12-17): Devin reviews default to `auto` (Devin's smart mode) instead of today's `dangerous` mode, and the level is configurable.

**Files:**
- Modify: `src/config.rs` (`[agents.<cli>] review_level`: `auto` (default), `ask`, or `full`; `full` on the Mac sets eevee's `allow_full_locally`, and the config check says so in its warning), `src/review.rs`, the page's review view, `README.md`
- Test: `tests/blackbox/review_level.rs`

**Behavior:**
- `auto`: the review runs with `run_once` at level `auto`; anything the CLI's safe mode doesn't allow is refused, since nobody answers.
- `ask`: the review runs as an eevee session at level `ask`; each `ApprovalRequested` shows on the review's page with its options, and the user's answer goes back through `turn.respond`. A review waiting on an approval says so in the queue, and its time limit keeps running.
- `full`: today's Devin behavior (`dangerous`; Claude's and Codex's equivalents), on the Mac only with this explicit setting.

- [ ] **Step 1: Write the failing tests:** `a_devin_review_defaults_to_smart_mode`, `review_level_full_sets_allow_full_locally`, `an_ask_level_review_shows_its_approval_and_continues_after_the_answer` (stand-in ACP agent requests one approval).
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Checks; commit `feat(review): choose each CLI's review permission level, with approvals on the page`.

### Task 2: Reviews and polls through `run_once`

**Files:**
- Modify: `src/agent/mod.rs`, `claude.rs`, `codex.rs`, `devin.rs`, `devin_clean.rs` (each job's `RunSpec`: agent with model and the CLI's options, `Profile { level, settings, folders, network, web, effort, keep_session }` as eevee plan 1 Task 4 maps each form, the broker's variables and `gh` shim from `github::seal` as additions, `answer_schema` from `schemas/findings.json` for Claude, the findings file for Devin and Codex); `src/agent/github.rs` (seal becomes eevee's minimal environment plus Whooper's additions)
- Keep: `broker.rs`

- [ ] **Step 1:** Baseline: `cargo test --locked 2>&1 | grep "test result"`.
- [ ] **Step 2:** Replace; reviews and polls first.
- [ ] **Step 3:** Whooper's checks (`cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`); counts match the baseline; commit `refactor(agent): reviews and polls run through eevee`.

### Task 3: Asks through `run_once` with `resume`

**Files:** the same adapters' ask paths (`--resume`, `codex exec resume`), `src/ask_workspace.rs` untouched.

- [ ] **Step 1:** Baseline.
- [ ] **Step 2:** Replace; `Level::Auto`; the session id comes back in `Outcome.session_id`.
- [ ] **Step 3:** Checks; commit `refactor(agent): asks run through eevee`.

### Task 4: Reviews on a provider

**Files:**
- Create: `src/review/env_place.rs` (setup environment, bundle, checkouts, `setup`, snapshot, delete; each agent step as an eevee provider run `from_snapshot` with `before = [start]`, a socket bridge to the broker, and the run's outputs written into the run folder from eevee's `Outcome`), `src/environment_file.rs`, `src/bin/whooper-fake-provider.rs`
- Modify: `src/config.rs` (`[repos."org/name"] environment`; `review_place(repo) -> Option<ReviewPlace>` reading the eevee config), `src/review.rs` (choose the provider path), `README.md` ("Reviews on a provider")
- Test: `tests/blackbox/env_reviews.rs`

**Interfaces:**
- Placement errors fail the review at start naming the provider's reason; `run.json` records `place: {provider, environments: [ids]}` while they live; `whooper clean` deletes recorded leftovers and those `list` finds by `{owner, product: whooper}`.

- [ ] **Step 1: Write the failing tests** (fake provider, stand-in agent, a repo with `setup` and `start` commands):
  - `a_review_on_a_provider_runs_setup_once_and_each_agent_step_from_its_snapshot` (findings and overview arrive; the fake recorded one setup environment and one environment per agent step, each from the snapshot; none remain).
  - `the_setup_secret_reaches_only_the_setup_environment` (`FAKE_PROVIDER_SECRET_GITHUB_READ_TOKEN=tok`; the setup command sees it; the agent's `env` and a `grep -r tok` of its workdir find nothing; no provider message holds it).
  - `the_agent_reads_github_through_the_bridge_and_the_allowlist` (an allowlisted read answers; a write is refused by the broker as locally).
  - `start_runs_before_each_agent_step`.
  - `stopping_during_setup_deletes_everything_within_30_seconds`.
  - `a_cache_outside_the_workspace_is_named_in_the_setup_log`.
  - `a_review_of_a_repo_on_a_provider_without_an_environment_file_is_refused_naming_it`.
- [ ] **Step 2:** Run `cargo test --locked --test blackbox env_reviews`; expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Checks; commit `feat(review): run reviews' agent steps on a provider`.

### Task 5: A real repo on CoreWeave (with the owner)

- [ ] **Step 1:** The owner picks a repo, writes its environment file (image, `setup`, `start`), builds and pushes the image, and adds its setup secret and the agent's login secret to their Forge team.
- [ ] **Step 2:** Configure `[whooper] review = "coreweave"` in `~/.config/eevee/config.toml` and the repo's `environment` in Whooper's config.
- [ ] **Step 3:** Run one review of a small PR; compare its findings with a local review of the same head; `coreweave-provider list --label product=whooper` prints nothing afterwards.
- [ ] **Step 4:** Record setup time, snapshot size, and per-step create time in `README.md`; commit `docs: measured review times on a provider`.
