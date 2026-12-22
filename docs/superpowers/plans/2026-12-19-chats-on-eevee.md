# Prompting Time Chats on eevee Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prompting Time's chats run on eevee's `Session` through one bridge, CLI by CLI, with no visible change.

**Architecture:** eevee gains the per-turn options and event detail PT's adapters have (Tasks 1–4, 7); PT gains `providers/eevee.rs`, implementing its provider trait on `eevee::session::Session`, chosen per CLI by `[engine]` (Tasks 5, 6, 8); the old adapters go after a week each (Task 9).

**Tech Stack:** Rust (eevee `crates/eevee`; PT `crates/prompting-time-core`), eevee's stand-in CLIs and fixtures, PT's `adapter_contract.rs`.

**Spec:** `docs/superpowers/specs/2026-12-19-chats-on-eevee-design.md`; gap list (2026-12-19) cited by number as G1–G15 below.

## Global Constraints

- PT's runtime, store, router, handoff, workspace, thinking (Auto), and UI events don't change, except to call the bridge.
- `[engine] <cli> = "eevee" | "native"`, default `native` until the task that switches it sets `eevee`.
- eevee: no async runtime, no new dependency without the 7-day rule; AGENTS.md's porting and fail-closed rules hold.
- Each CLI's settings as its native adapter runs it: Claude `settings: none` (`--setting-sources=`, an empty `--strict-mcp-config`); Devin and Codex `settings: user` (the user's own config), so Codex chats keep threads across app restarts.
- Devin steer in PT stays refused (PT's rule).
- Before each push: the repo's gates and a Whooper review on CoreWeave (`review-local --swarm 2`); PT installs per AGENTS.md with a database backup.

## Review Focus

1. A chat started on `native` then switched to `eevee` (or back) mid-conversation: it resumes the same native session. Test in Task 5.
2. A turn that fails after the CLI got the message: PT marks it `MayHaveDispatched`, never retries blindly. Test in Task 5.
3. Per-turn effort the CLI refuses (Claude rejects per-turn effort change): the turn reports the applied effort, as PT shows today. Test in Task 4.
4. Two chats on one shared Codex app-server, one interrupted: the other's turn is untouched. Test in Task 7.
5. An app restart mid-turn on the eevee engine: PT's recovery claim resumes the session as with the native engine. Test in Task 5.

---

### Task 1: eevee per-turn options (G1, G2)
**Files:** `crates/eevee/src/session/mod.rs` (`TurnOptions { effort: Option<Effort>, context_budget: Option<u64> }`, `Session::send_with(prompt, &TurnOptions)`), `session/claude.rs`, `session/codex.rs`, `session/acp.rs` (refuse what a CLI can't do per turn, `Kind::Refused`); README Sessions.
**Produces:** `Session::send_with`; `send` = `send_with(prompt, &TurnOptions::default())`.
- [ ] Tests: `claude_effort_per_turn_starts_the_turn_with_it`, `codex_effort_per_turn_sets_the_turn_effort`, `context_budget_per_turn_where_supported`, `a_per_turn_option_a_cli_cant_take_is_refused`. Fail, implement, pass, gates, commit `feat(eevee): per-turn effort and context budget`.

### Task 2: eevee approval and question detail (G10)
**Files:** `crates/eevee/src/events.rs` (`ApprovalRequested { operation, scope, details: Value, .. }`, `QuestionAsked` with multi-select answers), each adapter's mapping, `Turn::respond` taking `Answers(BTreeMap<String, Vec<String>>)`.
- [ ] Tests from each CLI's recorded fixtures: details present; a Claude multi-select question answered (no longer denied). Commit `feat(eevee): approval and question detail`.

### Task 3: eevee compaction, sub-agent, progress, and file-change events (G4, G9, G12)
**Files:** `events.rs` (`Compacted { summary, native_id, boundary_id }`, `SubAgent` child statuses and native item ids, `Progress`, `FileChange`), adapters.
- [ ] Tests from fixtures per CLI. Commit `feat(eevee): compaction ids, sub-agent statuses, progress and file-change events`.

### Task 4: eevee Claude thinking-settings check (G7)
**Files:** `session/claude.rs` (`Session::claude_settings() -> ClaudeApplied { model, effort, supported_efforts }`).
- [ ] Tests with the Claude session fixture, including Review Focus 3. Commit `feat(eevee): Claude's applied thinking settings`.
- [ ] Push Tasks 1–4 after gates and a Whooper review on CoreWeave.

### Task 5: PT bridge and the Claude switch
**Files:** create `crates/prompting-time-core/src/providers/eevee.rs` (implements PT's provider trait: start, resume, turn with `TurnRequest` → `TurnOptions`, events → PT events, errors → `DispatchCertainty`); `[engine]` config; `adapter_contract.rs` runs every contract against `native` and `eevee`; bump eevee.
- [ ] Contract tests pass on both engines for Claude; Review Focus 1, 2, 5 tests. Gates (PT's full list in AGENTS.md / earlier plans). Set `[engine] claude = "eevee"`. Commit, Whooper review on CoreWeave, install (database backup).

### Task 6: Devin switch
- [x] Contract tests on both engines for Devin; steer stays refused. Set `[engine] devin = "eevee"`. Commit, review, install.

### Task 7: eevee shared Codex app-server and model discovery (G5, G6)
**Files:** `session/codex.rs` (`CodexServer::start(spec) -> Arc<CodexServer>`; `Session::start_on(server, spec)`, sessions as threads; `CodexServer::models() -> Vec<ModelInfo { id, supported_efforts, default_effort }>`).
- [ ] Tests with the recorded app-server protocol; Review Focus 4. Commit, review, push.

### Task 8: Codex switch
- [x] Bridge uses one `CodexServer` for all chats; contract tests on both engines for Codex; model discovery feeds PT's `ThinkingConfiguration`. Set `[engine] codex = "eevee"`. Commit, review, install.

### Task 9: Remove the native adapters (a week after each switch)
- [x] For each CLI with a week of Matt's use and no regression: delete its native adapter, `process.rs`/`command.rs`/`codex_children.rs` once unused, and its `[engine]` value. Commit, review, install. Done 2026-12-22 for all three at once (Matt chose not to wait the week; rollback is a revert of the commit). `command.rs` stays (health checks and plugins use it); the spec's "Removing the native adapters" says what moved.
