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
  - Settings per CLI, as each native adapter runs it: Claude's chats use `settings: none`, the
    native adapter's `--setting-sources=` with an empty `--strict-mcp-config`, so Claude loads
    no settings files, hooks, plugins, or MCP servers. Devin's (`devin acp`) and Codex's
    (`codex app-server`) native adapters run with the user's own config, so theirs use
    `settings: user`, which also keeps Codex threads across app restarts as today.
  - Workdir config refusals don't touch PT's chats: eevee refuses `.codex/` and `.devin/` only
    with `settings: none`, which Codex and Devin chats don't use, and a Claude session with
    settings off loads no project settings, so it starts in any folder.
- Each stage: TDD, PT's gates, a Whooper review on CoreWeave, then install with a database backup
  per PT's AGENTS.md.

## Claude on eevee: what differs from the native adapter

Claude's chats switched first (`engine.claude` in config.json; `providers/eevee.rs`). The
adapter contract tests (`adapter_contract.rs`'s `claude_engines`) run every Claude contract on
both engines; these differences are decided, and each is asserted where a test covers it:

- **Auto's capped effort.** The native adapter starts Claude with the effort Auto chose and
  reports the effort Claude applied (a model or organization cap). eevee refuses a turn whose
  effort Claude doesn't apply before its message, so the bridge starts the turn once more with
  the effort `claude_settings()` reported. The chat shows the same applied effort; Claude starts
  twice for that turn. Manual effort Claude caps is refused, as before.
- **Context budget by Claude's settings, not its version.** The native adapter sets a budget only
  on the Claude versions it was checked on (2.1.205, 2.1.286); eevee runs Claude 2.1.314 and up
  (its version floor, so an older Claude is refused when the chat's session opens) and refuses a
  budget Claude's settings readback doesn't apply.
- **Settings Claude doesn't say.** A turn with no effort or budget of its own runs when Claude's
  settings can't be read, or say a model or effort list Prompting Time can't show, and reports
  no thinking configuration; the native adapter refuses it.
- **Lines eevee doesn't read.** The native adapter fails a turn on a Claude line outside its list;
  the bridge reads sub-agent tasks and compaction states from what eevee keeps as it came
  (`Event::Raw`) and ignores the rest, as eevee's events do. Like the native adapter, it fails a
  turn whose message contradicts its streamed text, or that passes the native bounds on a
  turn's message, tool, and task ids (1024 each) and text (8 MiB).
- **Auto's second start shares the wait.** A turn's start waits 30 s for Claude to initialize,
  report its settings, and take the message, as the native adapter does (its
  `OPERATION_TIMEOUT`); past it the start fails `claude-initialize-timeout`, its Claude killed.
  When Auto starts Claude again with a capped effort, both starts share the 30 s. Until Claude has
  the message, the turn can be cancelled (its Claude killed, no message sent) but not interrupted.
- **Questions** show the header "Question" and no option descriptions, which eevee's events don't
  carry. Multi-select questions stay declined.
- **Message ids.** Streamed text is keyed by Claude's message id, not message id and block; the
  text is the same.
- **Transcripts.** eevee writes each session's transcript (every line to and from Claude, its
  events, and Claude's stderr) to a folder of its own in `eevee-transcripts/` in Application
  Support; the native adapter keeps none, and nothing reads them but a person debugging the
  bridge. As Prompting Time opens, it removes the folders whose files last changed over a week
  ago (`remove_old_transcripts`), as it removes archived chats' worktrees by age when it opens.
  Chats are archived, never deleted, so there is no deletion to remove them with.

A stop kills Claude at once on both engines: eevee's session is stopped (`Session::stop`), and
the chat's next turn opens it again under its id, resuming it once a message reached Claude.

Errors map to dispatch certainty as before: what eevee refuses before the message, a missing
Claude, or one too old is `NotDispatched`; everything else, including a failure to resume,
is `MayHaveDispatched`, so the runtime never sends the turn again or to a fallback.

## Not in scope

Running PT's chats in the cloud (possible later with eevee's provider sessions, but PT's chats
need the user's project folders); a model picker in Golem's chat or Whooper's asks (each product
wires eevee's new per-turn options itself, later).
