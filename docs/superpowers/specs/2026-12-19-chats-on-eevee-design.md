# Prompting Time's chats on eevee: design

Status: draft for Matt's approval, 2026-12-19.

## Why

Prompting Time drives Claude, Codex, and Devin with its own adapters, while Golem and Whooper use
eevee, which was ported from those same adapters. Two engines drift: a CLI change is fixed twice
or once, and eevee's newer work (version checks, Codex interrupt rules, provider sessions, pause
and resume) never reaches Prompting Time's chats. Matt chose one engine, as a background
modernization: no visible change to the chats, done in stages.

## What moves and what stays

```
 Prompting Time
 ┌───────────────────────────────────────────────┐
 │ runtime, queue, dispatch leases, store (SQLite)│  stays
 │ router, handoff, workspace, thinking (Auto)    │  stays
 │ UI events                                      │  stays
 │ providers/{claude,codex,devin}.rs  ─────────────┼─► replaced by one bridge:
 │ process.rs, command.rs, codex_children.rs      │    providers/eevee.rs, which
 └───────────────────────────────────────────────┘    implements PT's provider trait
                                                       on eevee::session::Session
```

Prompting Time keeps every product concept (conversations, the queue, leases and fencing, the
handoff capsule, provider fallback, its database). Only the code that speaks each CLI's protocol
goes. The bridge maps eevee events to PT's provider events and PT's turn requests to eevee turns.

## What eevee gains first (useful to Golem and Whooper too)

From the gap list (2026-12-19), each an eevee change with its own tests:

1. **Per-turn options:** effort and context budget on `Session::send` (today fixed at start).
2. **Richer approvals and questions:** operation, scope, details, and multi-answer questions.
3. **Compaction detail:** the native ids and boundary on `Event::Compacted`, so PT's handoff and
   stored boundaries keep working.
4. **Sub-agent detail:** child statuses and native item ids on sub-agent events.
5. **Codex:** a shared app-server that many sessions use as threads (PT's model; eevee runs one
   per session today), and `model/list` discovery of each model's supported efforts.
6. **Claude:** the thinking-settings check (applied model, supported effort levels).
7. **Progress and file-change evidence events,** where PT's UI shows them.

## Order, safest first

1. **Claude.** One process per turn in both engines, the smallest difference; proves the bridge.
2. **Devin (ACP).** A small adapter. One behavior changes: eevee's steer cancels and resends where
   PT had none; PT keeps its own steer rule (refuse) unless Matt wants eevee's.
3. **Codex.** Last, after the shared app-server, model discovery, and compaction ids land.

## Keeping it invisible

- **A switch per CLI** in Prompting Time's config (`[engine] claude = "eevee" | "native"`), so a
  problem is one setting away from the old adapter. The old adapter is deleted once its CLI has
  run on eevee for a week of Matt's use without a regression.
- **Side by side:** PT's existing adapter contract tests (`adapter_contract.rs`) run against both
  engines; a difference is a bug in the bridge or eevee, or a decision written down here.
- **Behavior eevee adds, decided now:**
  - CLI version floors: kept (a too-old CLI is refused with the version found; Matt's CLIs pass).
  - Workdir config refusals apply only to `settings: none`; PT's chats run with the user's
    settings, so project folders with `.codex/` or `.devin/` keep working.
  - Codex chats use `settings: user`, so threads persist across app restarts as today.
- Each stage: TDD, PT's gates, a Whooper review on CoreWeave, then install with a database backup
  per PT's AGENTS.md.

## Not in scope

Running PT's chats in the cloud (possible later with eevee's provider sessions, but PT's chats
need the user's project folders); a model picker in Golem's chat or Whooper's asks (each product
wires eevee's new per-turn options itself, later).
