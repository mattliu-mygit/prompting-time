# Every chat like Trubbish's, round 2: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every chat's composer has Trubbish's shape — a chip on the left for how the agent runs, the context ring by Send holding "Compacts at", and the compact picker naming model and effort — with Prompting Time keeping its Auto routing and the plugins starting on their own suggested model.

**Architecture:** Each product keeps its runtime. Ditto 0.19.2 exports `ContextRing` and lets a product name its Default model row. Prompting Time records eevee's per-turn usage per conversation and draws the ring; Wooper and Golem fill their suggested model into new chats' choices and give older chats a choice from the agent they ran on.

**Tech Stack:** Rust (Prompting Time's core/api/Tauri crates; Wooper; Golem), Solid 2 with solid-ditto, eevee/eevee-chat at `bef9d0f5e6b265285725300b9cf3a87b71c9ea7d`.

**Spec:** `docs/superpowers/specs/2026-12-25-chats-unified-design.md` (read it first).

## Global Constraints

- solid-ditto exactly **0.19.2** everywhere once Matt publishes it; until then, try it with `npm install --no-save ~/ditto-0.19/solid-ditto-0.19.2.tgz`.
- eevee stays at `bef9d0f5e6b265285725300b9cf3a87b71c9ea7d`.
- No Auto routing outside Prompting Time. Prompting Time's Auto and "Routes by" stay in its picker.
- No permission changes anywhere: chips only report. Wooper's asks keep their levels (its AGENTS.md).
- Every option a picker offers today stays reachable.
- Public repos: no personal paths, employer names, or real IDs. No compatibility code for formats nothing writes; data written by released builds (older chats) is real and must keep working.
- Each repo: its AGENTS.md checks, a Wooper review (`/Users/mliu/wooper-public-contract/bin/wooper review-local-work <checkout> --base origin/<default> --committed --wait --json`), then a fast-forward push.

## Review Focus

1. A conversation with no reported usage yet (new, or a provider that never reports): no ring, no "0 of 0" — the composer looks as today.
2. A handoff to another AI mid-conversation: the ring shows the new session's numbers, never the old AI's window with the new AI's usage.
3. Older Wooper Ask conversations and Golem chats (written before choices existed) open, show the picker, and `choose` works on them.
4. Golem on Cursor or a custom command: no picker, a read-only chip naming the agent; nothing errors.
5. Narrow panes (Prompting Time at its narrowest, plugin panes at 320 px): Send, ring, and picker stay visible in WebKit.

---

### Task 1: Ditto 0.19.2 — export ContextRing; release

**Repo:** `~/ditto-0.19` (origin/main; 0.19.2 is pushed, unpublished, with the composer row fix, `auto.disabled`, and `defaultModel`).

**Interfaces — Produces:** `export { ContextRing, type ContextRingProps } from "./ContextRing"` in `src/chat/index.ts`; `ContextRingProps = { context: ContextTokens | null | undefined; budgets?: readonly number[]; budget?: number; onBudget?(size: number | undefined): void }` (keep its current prop names; document them).

- [ ] Test: importing `ContextRing` from `solid-ditto/chat` renders the ring for a `ContextTokens` and its popover's "Compacts at" calls `onBudget`; nothing renders for `null`.
- [ ] Export it; REFERENCE.md and the skill say a page on `Composer` puts it in `toolbarEnd` before the picker; DESIGN.md's 0.19.2 entry lists it.
- [ ] Checks (`npm test`, typecheck, build, `check:gallery`), Wooper review, push, `npm pack`. Matt publishes 0.19.2.

### Task 2: Prompting Time — context per conversation (runtime)

**Files:** `crates/prompting-time-core/src/providers/mod.rs` (new `ProviderEvent::ContextUsage`), `providers/eevee.rs` (map eevee's `Event::Usage` and the turn's tokens), `runtime.rs` (keep it per conversation; reset on a new session/handoff), `migrations/0004_context.sql` (`ALTER TABLE conversations ADD COLUMN context_json TEXT`), `store.rs` / `store/` (read/write), `domain.rs` or the summary type (`ConversationSummary.context`), backups (a new backed-up column bumps `BACKUP_FORMAT_VERSION`, the repo's rule), `crates/prompting-time-api` (`wire.ts` regenerated), `src/bridge/types.ts` regenerated.

**Interfaces — Produces:** `ConversationSummary.context?: ContextTokens | null` in TS (optional: a cloud instance on an older build omits it), Rust `Option<ContextTokens>` with eevee-chat's `ContextTokens` shape (`used`, `window`, `compacts_at`, `last_turn: Tokens | null`, `turns_total: Tokens`); `compacts_at` from the conversation's context budget (`requested_tokens()`), else null.

- [ ] Tests: a Claude stand-in turn reporting usage sets the summary's `context` (used, window, last turn, total); a second turn adds to `turns_total`; a handoff to another provider starts from that session's first report; a provider that reports nothing leaves `context` null; the value survives a restart and a backup round trip.
- [ ] Implement; Rust checks; vitest `src/bridge src/app`; commit.

### Task 3: Prompting Time — composer like Trubbish's

**Files:** `src/features/timeline/Composer.tsx` (+ test), `src/app.css` if needed, `tests/browser/` fixture data and `scripts/check-browser.js`, package.json/lockfile/pnpm-workspace for 0.19.2.

**Interfaces — Consumes:** Task 1's `ContextRing`; Task 2's `ConversationSummary.context`; Ditto's `auto.disabled`/`disabledReason`.

- [ ] Tests:
  - the ring renders from `conversation.context` with Prompting Time's 200k–500k sizes in its popover, and choosing one calls `setContextBudget`; no ring while `context` is null;
  - the picker gets no `budgets` ("Compacts at" isn't in its menu);
  - the mode chip reads "Asks first" for Claude and Devin and "Workspace sandbox" for Codex, with a tooltip; for Auto it names the provider that ran last, else Claude/Devin's;
  - the face: pinned → Ditto's model and effort name; Auto → `auto.label` "Auto · <provider> <model> <effort>" of the last turn, "Auto · <profile>" before any turn;
  - while switching is blocked, Auto is `disabled` with the reason;
  - browser check: at the narrowest window and 1024 wide, Send, ring and picker are visible and inside the box (extend Task 7's check from the last plan).
- [ ] Implement; full AGENTS.md checks; Wooper review over Tasks 2–3; push.

### Task 4: Wooper — suggested model, older chats, 0.19.2

**Files:** `src/ask_chat.rs` (`next_choice`, `choose`, `show`), black-box asks tests, `page/src/review/Ask.tsx` (+ tests), `page/src/review/review.css` (drop the `flex-basis` workaround), `page/package.json`.

- [ ] Tests: with no remembered choice, `next_choice` names `ask_model` for its AI (`{"ai":"claude","model":"<ask_model>"}`); an Ask conversation whose settings have `agent` but no `ai` reports a `choice` from `agent` and `ask-choose --chat` works on it (its level unchanged); the picker passes `defaultModel={{ label: "Wooper's ask model", description: <model> }}`; the WebKit 320 px composer check passes without the workaround.
- [ ] Implement; checks; Wooper review; push; update `~/wooper-public-contract` at install time.

### Task 5: Golem — suggested model, older chats, Cursor/custom chip, 0.19.2

**Files:** `crates/golem/src/chat/` (new chat's choice from `chat_harness` + `chat_harness_model`; `view`'s `choice` for chats whose harness setting has no `ai`, from the preset; `chat-choose` on them), tests, `page/src/hillclimb/Chat.tsx` (+ test), `page/package.json`.

- [ ] Tests: a new chat's `choice` is `{"ai":"devin","model":"swe-2-high"}` when the setting says so; an older devin/claude/codex chat reports a `choice` and `chat-choose` works; a Cursor or custom chat shows a read-only chip naming the agent where the picker goes; `defaultModel` reads "Golem's chat model" with the setting's model, or the AI's own default when blank; `check:layout` passes.
- [ ] Implement; checks; Wooper review; push; rebuild `~/golem`'s binary and page at install time.

### Task 6: Trubbish and Rotom — 0.19.2

- [ ] Bump, checks, Wooper review, push, rebuild installed pages.

### After the plan

Final whole-branch reviews; install Prompting Time (migration: back up the database), Wooper, Golem; Matt quits and reopens Prompting Time.
