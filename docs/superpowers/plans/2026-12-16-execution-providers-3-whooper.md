# Execution providers, plan 3: Whooper reviews on a provider

> **Superseded** by `2026-12-17-eevee-4-whooper.md` (agents now run through eevee, `~/repos/rust-eevee`). Kept for its history and rationale.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Whooper review of a repo configured to a provider runs its checkouts, setup script, steps, agent, and teardown in that provider's environments, while the round, GitHub reads, and posting stay on the Mac; reviews not configured run locally exactly as today.

**Architecture:** `Review::go` splits at one seam: `prepare` (on the Mac: GitHub reads, the clone fetch, the merge base, the run folder's inputs) and `execute` (checkouts through teardown), with `execute` taking a `Place`. Locally, `Place` is today's checkout slot. On a provider, Whooper puts a git bundle, the run folder's inputs, and a Linux build of Whooper into a setup environment that holds the setup-only secrets, runs `whooper review-in-env --phase setup` there, snapshots `/workspace`, deletes it, creates the review environment from the snapshot without those secrets, runs `whooper review-in-env --phase review`, and copies the run folder back.

**Tech Stack:** Rust (Whooper), `execution-provider` (plan 1) with its `fake` feature for tests, Docker on the Mac for the Linux build.

**Spec:** `~/repos/prompting-time/docs/superpowers/specs/2026-12-16-execution-providers-design.md` (Phase 2). Depends on plan 1.

## Global Constraints

- Job names in the config: `[whooper] review`, `ask`, `swarm`. This plan moves `review` only; `ask` and `swarm` on a provider are refused with "runs locally only for now".
- A repo's environment file is named by `[repos."org/name"] environment` in Whooper's config, a path relative to Whooper's config folder, holding `{"definition": <EnvironmentDefinition>, "setup_secrets": [...], "review_network": <Network>}`. A review of a repo configured to a provider whose config names no environment file is refused at start, naming the repo and the setting.
- The agent's login reaches the review environment only as a provider secret: `DEVIN_CREDS` (Devin), `CLAUDE_CODE_OAUTH_TOKEN` (Claude Code), `CODEX_AUTH_JSON` (Codex), the same names Golem uses.
- `setup_secrets` (for example-org/example-monorepo, `GITHUB_READ_TOKEN`) exist only in the setup environment. The review environment never holds them, and neither environment holds any GitHub credential of the review's: the agent reads GitHub only through `github.json` and Whooper's `gh` shim, as today.
- The setup environment's network is `definition.network` (for example-org/example-monorepo, `open`); the review environment's is `review_network` (default: the agent CLI's API hosts only).
- Labels on every environment: `owner` (a hash of Whooper's state folder path), `product=whooper`, `run=<run id>`, `phase=<setup|review>`. Lifetimes: setup the review time limit, review the review time limit plus 15 minutes.
- `whooper stop`, a review's time limit, and Prompting Time's Stop delete the review's environments within 30 seconds.
- Local reviews keep today's behavior; all existing unit and black-box tests pass unchanged after every task.

## Review Focus

- A review stopped during setup: the setup environment is deleted and no snapshot is left. Test in Task 3.
- The agent in the review environment looking for the GitHub token (`env`, `/proc/1/environ`, the snapshot's files): finds nothing. Test in Task 3.
- A setup script that writes Go's module cache outside `/workspace`: the review doesn't silently lose it; the setup step's log says caches must live under `/workspace` (`GOMODCACHE`, `npm_config_cache`). Test in Task 3.
- The Mac losing the provider mid-review: the review fails with the provider's reason, records which environment to delete, and `whooper clean` deletes it. Test in Task 4.
- A run folder whose results are large (transcripts, test logs): copied back whole, within the 64 MiB-per-message limit by splitting per folder. Test in Task 3.

---

### Task 1: Linux build, config, environment file, fake provider binary

**Files:**
- Create: `scripts/build-linux` (builds `bin/whooper-linux-x86_64` in Docker with the `rust` image pinned by digest at a release at least 7 days old; `bin/whooper-linux-x86_64` is gitignored)
- Create: `src/placement.rs`
- Create: `src/bin/whooper-fake-provider.rs` (calls `execution_provider::fake::serve` with `$FAKE_PROVIDER_STATE`; `scripts/build-release` keeps shipping only `whooper`)
- Modify: `Cargo.toml` (`execution-provider` as a path dependency until Matt pushes its repo, then pinned `git` `rev`; dev-dependency with `fake`), `src/config.rs` (`environment` in a repo's table), `schemas/settings.json` (the repo setting), `AGENTS.md` of `~/whooper-public-contract` (deploy runs `scripts/build-linux`)
- Test: `src/placement.rs` unit tests, `tests/blackbox/placement.rs`

**Interfaces:**
- Produces, in `placement`:
  - `struct EnvironmentFile { definition: EnvironmentDefinition, setup_secrets: Vec<String>, review_network: Option<Network> }`, read with `EnvironmentFile::load(path: &Path) -> Result<EnvironmentFile>`.
  - `struct ReviewPlace { provider: Arc<Provider>, file: EnvironmentFile, binary: PathBuf }`.
  - `fn review_place(whooper: &Whooper, repo: &str, agent: &str) -> Result<Option<ReviewPlace>>`: `None` when `[whooper] review` is local or unset; otherwise spawns the provider (once per process), checks `snapshots` and `network_allowlist` capabilities and `check()`, and finds the Linux binary at `bin/whooper-linux-x86_64`, or `$WHOOPER_ENV_BINARY` (tests point it at the Mac's own binary). Errors name the setting, the file, or the provider's reason.

- [ ] **Step 1: Write the failing tests:** unit `an_environment_file_reads_its_definition_setup_secrets_and_review_network`; black-box `a_review_of_a_repo_on_a_provider_without_an_environment_file_is_refused_naming_the_setting` and `a_review_with_no_execution_config_runs_locally_as_before` (an existing local review flow with `EXECUTION_PROVIDERS_CONFIG` unset).
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --locked placement`
  Expected: FAIL.
- [ ] **Step 3: Implement `placement.rs`, the config field, `scripts/build-linux`, and the fake binary.** Run `scripts/build-linux` once and check `file bin/whooper-linux-x86_64` says ELF x86-64.
- [ ] **Step 4: Run Whooper's checks**
  Run: `cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
  Expected: PASS.
- [ ] **Step 5: Commit** `feat: read where reviews run and each repo's environment file`.

### Task 2: Split `Review::go` into `prepare` and `execute`

A refactor with no behavior change, guarded by the existing tests.

**Files:**
- Modify: `src/review.rs`
- Create: `src/review/place.rs` (or a `place` module beside `review.rs`, following the file's existing layout)

**Interfaces:**
- Produces:
  - `struct Prepared { run: PathBuf, head_sha: String, merge_base: String, base_ref: String, changed: String, agent_name: String }` plus whatever `go` computes before its first checkout that `execute` reads; the implementer lists the fields from `go`'s body.
  - `trait Place { fn checkouts(&mut self, prepared: &Prepared) -> Result<Seats>; fn run_script(&self, ...); ... }`: the operations `execute` performs that touch the Mac (taking and putting checkout slots, running the setup and teardown scripts, running step commands, starting the agent), named from what `go` does today. `LocalPlace` wraps today's code.
  - `Review::prepare(&mut self, as_of: Option<&str>) -> Result<Prepared>` and `Review::execute(&mut self, prepared: &Prepared, place: &mut dyn Place) -> Result<()>`; `go` becomes `let p = self.prepare(as_of)?; self.execute(&p, &mut LocalPlace::new(...))`.

- [ ] **Step 1: Record the baseline**: `cargo test --locked 2>&1 | grep "test result"` (expect 262 unit and 545 black-box passing, or the current counts).
- [ ] **Step 2: Split `go`** along the seam, moving code, not rewriting it.
- [ ] **Step 3: Run Whooper's checks**
  Run: `cargo fmt --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked`
  Expected: the same counts as Step 1, all passing.
- [ ] **Step 4: Commit** `refactor(review): split go into prepare and execute over a Place`.

### Task 3: Reviews in provider environments

**Files:**
- Create: `src/review/env_place.rs` (the Mac side: `EnvPlace` implementing `Place`), `src/review_in_env.rs` (the environment side: the `review-in-env` subcommand)
- Modify: `src/main.rs` (subcommand `review-in-env --phase <setup|review> --job /whooper/job.json`), `src/review.rs` (choose `EnvPlace` when `review_place` returns one), `README.md` (a "Reviews on a provider" section)
- Test: `tests/blackbox/env_reviews.rs`

**Interfaces:**
- Consumes: Task 1's `ReviewPlace`; Task 2's `Prepared`, `Place`, `Review::execute`.
- Produces:
  - The job file `/whooper/job.json`: `{item, run_id, prepared, agent, config: <the parts of Whooper's config execute reads>}`, with paths rewritten for the environment: `/workspace/repo.bundle`, `/workspace/run`, checkouts under `/workspace/checkouts/{head,base}`, Whooper's home at `/whooper`.
  - `EnvPlace::new(place: ReviewPlace, run: &Path, labels: BTreeMap<String, String>) -> EnvPlace`. Its `execute` sequence: create the setup environment (`definition` with `secrets = setup_secrets`), `put` the bundle (`git bundle create` of the head and merge-base commits), the run folder's inputs, the job file, the skills, and the Linux binary; `exec whooper review-in-env --phase setup`, streaming output to the run's `setup.log`; `snapshot`; delete it; create the review environment `from_snapshot` with `secrets` = the agent's login and `network = review_network`; `exec whooper review-in-env --phase review`, streaming output to the run's logs and feeding the watchdog; `get /workspace/run` back into the run folder, one `get` per top-level entry; delete it. Every exit path deletes whichever environment exists, and `run.json` records `place: {provider, environments: [ids]}` while they live.
  - `review_in_env::main(phase, job)`: `setup` makes the checkouts from the bundle, runs the repo's setup script exactly as `execute` does locally, and warns in the setup log when `GOMODCACHE` or `npm_config_cache` points outside `/workspace`; `review` runs the steps, the agent, the merge and checks, and the teardown, writing the run folder.

- [ ] **Step 1: Write the failing tests** in `tests/blackbox/env_reviews.rs`, with `whooper-fake-provider`, `WHOOPER_ENV_BINARY` set to the Mac's `whooper`, the stand-in agent the existing review tests use, and a repo setup script:
  - `a_review_on_a_provider_runs_setup_and_the_agent_in_separate_environments_and_brings_back_its_findings`: findings and the overview arrive in the run folder; the fake recorded two environments, the second created from the first's snapshot; none remain.
  - `the_setup_secret_reaches_only_the_setup_environment`: `FAKE_PROVIDER_SECRET_GITHUB_READ_TOKEN=tok`; the setup script sees `GITHUB_READ_TOKEN`; the stand-in agent's `env` and a `grep -r tok /workspace` find nothing.
  - `stopping_during_setup_deletes_the_environment_and_leaves_no_snapshot`: `whooper stop` while the setup script sleeps; within 30 seconds the fake's state is empty.
  - `a_cache_outside_the_workspace_is_named_in_the_setup_log`: the setup script exports `GOMODCACHE=/root/go`; `setup.log` holds the warning.
  - `large_results_come_back_whole`: the stand-in writes a 100 MiB transcript split across files under `run/`; every file's size matches on the Mac.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test --locked --test blackbox env_reviews`
  Expected: FAIL.
- [ ] **Step 3: Implement `EnvPlace` and `review-in-env`.**
- [ ] **Step 4: Run Whooper's checks**
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(review): run reviews in provider environments, setup secrets in their own environment`.

### Task 4: Leftovers, status, and the page

**Files:**
- Modify: `src/run.rs` or wherever `whooper run` starts (sweep at start), `src/clean.rs` (`whooper clean` sweeps), `src/status.rs` (a review's `place`), `page/src/ReviewHeader.tsx`, `page/src/protocol.ts`
- Test: `tests/blackbox/env_reviews.rs` (more cases), `page/src/reviewHeader.test.tsx` (or the closest existing header test)

**Interfaces:**
- Produces: `placement::sweep(whooper: &Whooper) -> Vec<String>`: for the provider `[whooper] review` names, `list` by `{owner, product: whooper}`, deleting each environment whose run isn't running; returns lines for status and clean. The review header shows "Ran on coreweave" for a review whose `run.json` has a `place`.

- [ ] **Step 1: Write the failing tests:** `a_lost_provider_fails_the_review_and_clean_deletes_its_environment` (kill the fake mid-agent; the review fails naming the provider; restart the fake; `whooper clean --yes` deletes the recorded environment), `whooper_run_sweeps_leftover_environments_of_its_own_owner_only`, and the header test.
- [ ] **Step 2: Run them to verify they fail**
- [ ] **Step 3: Implement**
- [ ] **Step 4: Run Whooper's checks and the page's** (`cd page && npm run typecheck && npm test && npm run build`)
  Expected: PASS.
- [ ] **Step 5: Commit** `feat: sweep leftover review environments; show where a review ran`.

### Task 5: example-org/example-monorepo on CoreWeave (with Matt)

**Files (Matt's config, outside the repo):**
- Create: `~/.config/whooper/environments/example-monorepo.json` and `~/.config/whooper/environments/example-monorepo.Dockerfile` (Debian with Flox, Go, Bun, `devin`; Flox's environment for example-org/example-monorepo resolved at image build time)
- Modify: `~/.config/whooper/setup.sh` and `teardown.sh`: when `WHOOPER_PLACE=provider` (set by `review-in-env`), skip starting MySQL and ClickHouse with Docker and export the `services` hosts instead; keep `GOMODCACHE` under `/workspace`; use `GITHUB_READ_TOKEN` for private Go modules. A backup of each file first.

- [ ] **Step 1: Matt builds and pushes the image, and adds `GITHUB_READ_TOKEN` (a read-only fine-grained token for example-org/example-monorepo's private modules) and `DEVIN_CREDS` to his Forge team.**
- [ ] **Step 2: Write the environment file**: `definition.image` the pushed image, `services` the merge base's `services/api/docker-compose.yaml` MySQL and ClickHouse, `setup_secrets: ["GITHUB_READ_TOKEN"]`, `review_network` Devin's hosts.
- [ ] **Step 3: Adapt `setup.sh` and `teardown.sh`**, then confirm a local review still runs as before (`whooper review-local` on a example-org/example-monorepo branch).
- [ ] **Step 4: Run one real review on CoreWeave** (`[whooper] review = "coreweave"`, `whooper review-local --base <commit>` on a services/api change). Expected: findings arrive; `coreweave-provider list --label product=whooper` prints nothing after. Record what broke and fix it, or fall back to a prebuilt image holding the modules, as the spec allows.
- [ ] **Step 5: Commit** what changed in Whooper (docs, fixes) with what the live run showed.
