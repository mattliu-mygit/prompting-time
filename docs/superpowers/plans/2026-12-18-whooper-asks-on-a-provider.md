# Whooper Asks on a Provider Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Whooper's asks (except the fix conversation) run on an execution provider, each message in a fresh environment from the review's setup snapshot, with the conversation's state carried as archives on the Mac.

**Architecture:** eevee gains two things on provider runs: session carry (restore a session archive into the CLI's home before the CLI, pack the CLI's session files without its login after it, read back through the redaction) and after commands. Whooper places an ask on the provider its review ran on, at level `full`, resuming from `<run>/asks/<n>.state.tar.zst` and applying `<run>/asks/<n>.workspace.tar.zst` over the snapshot's checkouts; a review on a provider keeps its setup snapshot until it is removed or cleaned.

**Tech Stack:** Rust (eevee `crates/eevee`, Whooper), eevee-sandbox's fake provider, Whooper's `whooper-fake-provider`, stand-in CLIs.

**Spec:** `docs/superpowers/specs/2026-12-18-whooper-asks-on-a-provider-design.md` (this repo).

## Global Constraints

- eevee's AGENTS.md rules hold for every `src/provider/` change: no secret value in argv, env, messages, logs, or files eevee puts; read back only through `REDACT_SCRIPT`; redaction is all or nothing; after commands run under `unset "<secret>"`.
- Asks on a provider run at level `full`; on the Mac asks keep smart mode / auto (AGENTS.md "Why `ask` has no confirmation").
- `whooper ask --fixes` on a provider is refused: "the fix conversation runs on this Mac only, since it pushes with your git login".
- Archives: tar compressed with `zstd` when the image has it, else `gzip`; each under eevee's 64 MiB cap.
- `[ask] provider_snapshot_days`, default 14.
- Placement follows the review: a review whose `run.json` `place.provider` names a provider asks there; a review that ran on the Mac asks on the Mac.
- Tests never run real CLIs or providers. One live check on CoreWeave at the end (Task 5) with a temporary `EEVEE_CONFIG`.
- eevee: push `master` after its gates and a Whooper-on-CoreWeave review (`review-local`, temporary config with `[whooper] review = "coreweave"`). Whooper: same, then update `~/whooper-public-contract`.

## Review Focus

1. A session archive that holds the login's value (a CLI that copies its token into a session file): the pack must fail the run, never return a partial archive. Test in Task 2.
2. A follow-up after the review's snapshot was deleted: it runs on the Mac and says why, rather than failing. Test in Task 4.
3. Two follow-ups to one conversation at once: the second resumes the archive the first saved (the conversation's flock), never an older one. Test in Task 3.
4. A workspace patch that no longer applies (the snapshot changed): the ask starts from the clean checkouts and says so, rather than failing. Test in Task 3.
5. Stop during an ask on a provider: its environment is deleted (as reviews' stop does) and the previous archives stay usable. Test in Task 3.

---

### Task 1: eevee after commands

**Files:**
- Modify: `crates/eevee/src/spec.rs` (`RunSpec::after: Vec<String>`, next to `before`)
- Modify: `crates/eevee/src/provider/run.rs` (run them after the CLI, before the redaction step)
- Test: `crates/eevee/tests/provider_snapshot.rs` (or a new `tests/provider_after.rs`)

**Interfaces:**
- Produces: `RunSpec::after: Vec<String>`: each runs in `start_in` (or the run's workdir) after the CLI exits, in a session of its own under `unset "<secret>"`, output to a file read back only through the redaction to quote a failure; a failing after command fails the run naming its index. `RunSpec::check` refuses `after` on a local run ("after commands run on a provider only").

- [ ] **Step 1:** Tests: `after_commands_run_after_the_cli_and_their_files_come_back` (an after command writes a file named in `outputs`; the outcome's outputs hold it); `an_after_command_never_sees_the_secret` (the fake provider records env; the secret's variable is unset); `a_failing_after_command_fails_the_run_naming_it`; `after_on_a_local_run_is_refused`.
- [ ] **Step 2:** Run `cargo test -p eevee --test provider_after`; expect FAIL (no field).
- [ ] **Step 3:** Implement, reusing `BEFORE`'s script shape (`AFTER`).
- [ ] **Step 4:** Tests pass; full gates (`cargo fmt --check`, clippy `-D warnings`, `cargo test --workspace --all-features` via `scripts/test-leaves-nothing`).
- [ ] **Step 5:** Commit `feat(eevee): after commands on a provider run`.

### Task 2: eevee session carry

**Files:**
- Modify: `crates/eevee/src/spec.rs` (`ProviderPlacement::session: Option<SessionCarry>`)
- Modify: `crates/eevee/src/provider/run.rs`, `crates/eevee/src/registry.rs` (per-CLI session paths and login file)
- Modify: `crates/eevee/src/once/mod.rs` (`Outcome::session_archive: Option<PathBuf>`)
- Modify: README "Running on a provider" (Session carry)
- Test: `crates/eevee/tests/provider_session.rs`

**Interfaces:**
- Produces: `pub struct SessionCarry { pub restore: Option<PathBuf>, pub save: PathBuf }`. Before the CLI, eevee mounts `restore` and unpacks it into the run's home; after the CLI, it packs the CLI's session paths (`Cli::session_paths(home) -> Vec<PathBuf>`: Claude `.claude/projects`, Codex `$CODEX_HOME/sessions`, Devin its session store, Cursor `.cursor/chats` or refuse Cursor) excluding `Cli::login_file` and writes the archive, read back through the redaction, to `save`. With `session` set, `resume` and `keep_session` are allowed on a provider (and `settings: none` with them); without it they stay refused.

- [ ] **Step 1:** Tests: `a_carried_session_resumes_in_a_new_environment` (run 1 saves; run 2 restores and its stand-in CLI finds run 1's session file at the same home path); `the_archive_never_holds_the_login_file`; `a_session_file_holding_the_secret_fails_the_run_without_an_archive` (Review Focus 1); `resume_on_a_provider_without_session_is_still_refused`; `an_archive_past_64_mib_fails_saying_so`.
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement: unpack in eevee's login step's home before the CLI; pack as an eevee step after the CLI (after the after commands), into a file the redaction reads.
- [ ] **Step 4:** Tests pass; full gates.
- [ ] **Step 5:** Commit `feat(eevee): carry a CLI's session across provider runs`. Review with Whooper on CoreWeave (Tasks 1–2 together), fix, push `master`.

### Task 3: Whooper asks on a provider

**Files:**
- Modify: `src/ask.rs` (`run_ask`: placement), `src/config.rs` (drop `local_only("ask")` but for `--fixes`), `src/agent/once.rs` (`provider_spec` for an ask), `src/ask_workspace.rs` (provider conversations keep no local folder)
- Modify: eevee rev in `Cargo.toml` to Task 2's push
- Test: `tests/blackbox/ask_provider.rs`

**Interfaces:**
- Consumes: `RunSpec::after`, `ProviderPlacement::session`, `Outcome::session_archive` (Tasks 1–2); the review's `run.json` `place.provider` and `place.snapshot`.
- Produces: `<run>/asks/<n>.state.tar.zst`, `<run>/asks/<n>.workspace.tar.zst`; an ask's record notes `"place": "<provider>"`.

Per message on a provider: environment from `place.snapshot`, `start_in` `/workspace/head`, mounts the workspace archive at `/whooper/ask/workspace.tar.zst` with a `before` command applying it (on failure: reset to the snapshot's checkouts and note "the conversation's earlier edits no longer apply; starting from the PR's head"), the env file's `start` as a service, level `full` (Devin via `run_once` + `resume`, no ACP), `after` packing `git diff --binary` plus untracked files of `head` and `base` to an output, `session` restoring and saving the state archive.

- [ ] **Step 1:** Tests: `a_follow_up_on_a_provider_resumes_from_the_state_archive`; `edits_carry_to_the_next_message`; `a_stale_workspace_patch_starts_clean_and_says_so` (Review Focus 4); `two_follow_ups_at_once_resume_in_order` (Review Focus 3); `stop_deletes_the_environment_and_keeps_the_archives` (Review Focus 5); `fixes_on_a_provider_is_refused`; `a_review_on_the_mac_asks_on_the_mac`; `asks_on_a_provider_run_at_full_and_devin_without_acp`.
- [ ] **Step 2:** Run `cargo test --locked --test blackbox ask_provider`; expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Tests pass; Whooper gates (`cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`).
- [ ] **Step 5:** Commit `feat(ask): asks run on the provider their review ran on`.

### Task 4: Snapshot retention and fallback

**Files:**
- Modify: the review end (where it deletes the snapshot today), `src/clean.rs` (`whooper clean`), `src/config.rs` (`[ask] provider_snapshot_days`, default 14), the remove action, README ("Reviews on a provider", "Asks"), AGENTS.md if a rule changes
- Test: `tests/blackbox/ask_provider.rs`, `tests/blackbox/clean.rs`

**Interfaces:**
- Consumes: Task 3's placement.
- Produces: a review on a provider keeps `place.snapshot` at its end; Remove and `whooper clean --run` delete it; `whooper clean` deletes snapshots of reviews older than `provider_snapshot_days` and reports them.

- [ ] **Step 1:** Tests: `a_provider_review_keeps_its_snapshot_after_it_ends`; `remove_deletes_the_snapshot`; `clean_deletes_snapshots_older_than_the_setting`; `a_follow_up_whose_snapshot_is_gone_runs_on_the_mac_saying_why` (Review Focus 2).
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement; README and the settings form (if `[ask]` settings show there) document `provider_snapshot_days`.
- [ ] **Step 4:** Tests and page gates pass (`page/`: typecheck, test, build, check:webkit) if the form changed.
- [ ] **Step 5:** Commit `feat(review): a provider review keeps its snapshot for its asks`.

### Task 5: Live check, review, ship

- [ ] **Step 1:** With `EEVEE_CONFIG` a copy of Matt's config plus `[whooper] review = "coreweave"`, run a provider `review-local` of a small change in `~/golem`, then three asks in one conversation: a question, a follow-up that edits a file, a follow-up that reads the edit. Expected: each answer on CoreWeave (`place`), the edit visible in the third, archives present and small, `coreweave-provider list --label product=whooper` showing only the kept snapshot's review (none of the asks), then `whooper clean --run <id>` leaves nothing.
- [ ] **Step 2:** Review the branch with Whooper on CoreWeave (`review-local --swarm 2`), fix real findings.
- [ ] **Step 3:** Merge `origin/master`, gates, push `master`, update `~/whooper-public-contract`.
