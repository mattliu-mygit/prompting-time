# Prompting Time's chats on eevee: design

Status: done. Drafted 2026-12-19; Claude, Devin, and Codex switched 2026-12-20 to 2026-12-22, and
the native adapters and the per-CLI switch were removed on 2026-12-22 (see "Removing the native
adapters" below).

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

- **A switch per CLI** in Prompting Time's config (`engine.claude` = `"eevee"` or `"native"` in
  config.json, until 2026-12-22), so a problem was one setting away from the old adapter. The old adapter is deleted once its CLI has
  run on eevee for a week of Matt's use without a regression.
- **Side by side:** PT's existing adapter contract tests (`adapter_contract.rs`) ran against both
  engines until the adapters went; a difference was a bug in the bridge or eevee, or a decision
  written down here.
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

Claude's chats switched first (`providers/eevee.rs`). The adapter contract tests
(`adapter_contract.rs`'s `claude` module) ran every Claude contract on both engines; these
differences are decided, and each is asserted where a test covers it:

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

- **Environment.** Claude starts with Prompting Time's own environment, less `CLAUDECODE`, as
  the native adapter starts it (`provider_command`); until 2026-12-20 the bridge gave it only
  eevee's minimal one (its PATH, home, user, shell, temporary folder, and locale), so a tool
  Claude ran lacked variables such as `SSH_AUTH_SOCK`.

A stop kills Claude at once, as it did natively: eevee's session is stopped (`Session::stop`), and
the chat's next turn opens it again under its id, resuming it once a message reached Claude.

Errors map to dispatch certainty as before: what eevee refuses before the message, a missing
Claude, or one too old is `NotDispatched`; everything else, including a failure to resume,
is `MayHaveDispatched`, so the runtime never sends the turn again or to a fallback.

## Devin on eevee: what differs from the native adapter

Devin's chats switched second (the same bridge, `providers/eevee.rs`, with
`providers/eevee/acp.rs` reading eevee's ACP events). `adapter_contract.rs`'s `devin` module
runs every Devin contract against one stand-in (`tests/fixtures/devin_stand_in.py`), and `app.rs`
the restart (Review Focus 5). What matches:

- **The command line and settings:** `devin acp [--model=<name>]` with the user's own Devin
  config, rules, and MCP servers (`settings: user`), Prompting Time's environment less
  `ACP_BACKEND` and `DEVIN_MODEL`, `session/new` asking Devin to keep the session, and an empty
  `mcpServers`. The bridge names the configured model to eevee, which puts it after `acp`
  (eevee `4f37823`; before it Devin ignored the model, seen 2026-12-20 with Devin 3000.11.234),
  as `--model=<name>` where the native adapter passed `--model <name>`, which Devin reads alike.
- **A loaded session's model:** Devin's `--model` sets only a new session's model, and the native
  adapter left a loaded session on its own. eevee loads the session and opens no other; when the
  loaded session offers the configured model by that exact name (a value of its `model` config
  option, such as `claude-opus-5-5-medium`) and runs another, it switches that session to it
  with `session/set_config_option`, which Devin keeps. So a chat started before the configured
  model changed moves to the new model where the native adapter kept the old one. Under a name
  only `--model` resolves (an alias such as `opus`, or `claude-opus-5-5-high-fast`), the
  session keeps its own model, as before.
- **One `devin acp` per turn:** each turn's end stops it and the next turn loads the session
  (`session/load`), so no Devin runs between turns and each turn reads the user's config anew.
- **Waits:** a turn's start (opening the session and sending the message) waits 60 s, the
  native `SETUP_TIMEOUT`, failing `devin-setup-timeout`; an interrupt waits 10 s.
- **Thinking:** only Auto and Provider default, neither changing anything; the turn reports the
  model and thought level Devin's session names, else the configured model; a context budget is
  accepted but not sent.
- **Steering stays refused** (Prompting Time's rule), though eevee's would cancel the turn and
  send the text as the next.
- **Errors:** the native categories (`devin-native-session-missing-start-new-conversation`,
  `devin-stop-max-tokens`, `devin-stop-max-turn-requests`, `devin-stop-refusal`,
  `devin-prompt-failed`, `devin-result-with-pending-control`, a Devin that exits during the
  turn as `ProcessExited`), with the same dispatch certainty; Manual thinking, a missing or too
  old Devin, and a session id Devin never names are refused before Devin starts.

These differences are decided:

- **A new chat's first turn** runs on the `devin acp` that created its session rather than a
  second one, saving a start; a first turn that doesn't start stops it, so no Devin runs
  between turns either way. Devin then titles the session from that first message, as it
  doesn't when the session is loaded first (seen in `devin list`).
- **Thinking read from the transcript.** eevee keeps a session's configuration to itself, so the
  bridge reads the model and thought level from the latest `configOptions` result in the
  session's transcript (`stream.jsonl`, every line both ways): the same values the native
  adapter reads from `session/load`.
- **CLI version floor:** a Devin older than eevee runs (3000.11.234) is unavailable, saying so;
  each turn's open runs `devin --version` (about 0.1 s) for eevee's check.
- **The mode:** eevee puts the session in `accept-edits` (level `ask`), Devin's default; a
  session another client left in another mode is switched back, where the native adapter
  leaves it.
- **A start stopped while Devin loads the session** (its 60 s passed, the turn cancelled, or the
  app shutting down) sends no message on either engine, but eevee can't stop a session it is
  still opening: that `devin acp` runs until Devin answers the load, when the bridge stops it,
  or until eevee's own 180 s wait for the answer ends; the native adapter kills it at once.
- **Tool calls** read from eevee's events rather than Devin's lines: a call's input is eevee's
  detail (its command, path, pattern, query, or URL; natively its command or path); a call
  Devin rejected (`_meta`'s `cognition.ai/rejected`) or of a kind the native adapter doesn't
  know counts as maybe having changed something, where natively it changed nothing; its output
  falls back to Devin's `rawOutput` text; one without a title is "Tool call", not "Devin tool";
  and an update for a call the turn never announced shows rather than being dropped.
- **Lines eevee reads alike for every session:** updates aren't checked against the session's
  id (each `devin acp` runs one session), and a prompt's answer without a stop reason completes
  the turn rather than failing it.
- **Transcripts** go in `eevee-transcripts/`, one folder per turn's `devin acp`, removed a week
  after they last changed, as Claude's.

## Codex on eevee: what differs from the native adapter

Codex's chats switched third (the same bridge, `providers/eevee.rs`, with
`providers/eevee/codex.rs` reading eevee's events). `adapter_contract.rs`'s `codex` module runs
the Codex contracts against one stand-in app-server (`tests/fixtures/codex_stand_in.py`), most of
them comparing every event the runtime gets with what the native adapter gave it for the same
turn (`tests/fixtures/codex_turns/`, recorded from the native adapter before it went), and
`app.rs` the restart (Review Focus 5). Review Focus 2
(`an_app_server_that_exits_mid_turn_may_have_had_the_turn`,
`a_dropped_start_interrupts_its_turn_once_codex_names_it`, and the refusals before the prompt)
and 4 (`two_chats_share_the_app_server_and_an_interrupt_touches_one`) are tests there. eevee's
`session_codex.rs` pins the app-server's JSON-RPC layer (request ids, pending capacities,
buffering before `turn/start`'s answer, connection-fatal lines), which the native adapter's own
tests pinned for it. What matches:

- **One app-server for every chat:** eevee's `CodexServer`, started with the adapter (10 s for
  `initialize`, as natively), each chat a thread on it at `approvalPolicy: on-request` and
  `sandbox: workspace-write` (eevee's level `auto`), with the user's own Codex config
  (`settings: user`), Prompting Time's environment, and the configured model as `-c model=`. A
  session's group is Codex's `thread.sessionId`, as natively, so a chat keeps its thread and
  group across the switch.
- **Thinking:** the thread's model as Codex opened it, its efforts and default from `model/list`
  (listed once, or the turn is refused), Auto's effort when the model lists it, else its
  default, Provider default's from `config/read` for the thread's folder, else the model's
  default; every `turn/start` sends its effort. Refusals come before the prompt
  (`UnsupportedThinking`), and the turn reports the same configuration.
- **Events:** the bridge reads the line each eevee event came from in the session's transcript
  and reads it with `codex.rs`'s own functions, so items, compactions, sub-agent activity,
  questions (headers, option descriptions, `isOther`, `isSecret`, `autoResolutionMs`), and a
  sub-agent's requests (as `NativeChild`, answered as the sub-agent's thread) show as natively.
  An unknown notification of the turn passes on by its method alone.
- **Steering, interrupts, and ends:** `turn/steer` with the turn's id (30 s), `turn/interrupt`
  confirmed within 30 s, two interrupts sharing one end, the turn's and its sub-agents' waiting
  requests rejected when it ends, sub-agents still running interrupted, a failed turn
  `turn-failed`, and the app-server's exit `MayHaveDispatched` with `health` saying
  `codex-app-server-exited`.
- **Context budget:** only on Codex 0.153.4, as natively; another budget reopens the thread with
  it.

These differences are decided:

- **Efforts by eevee's names.** eevee names `minimal`, `low`, `medium`, `high`, `xhigh`, `max`,
  and `ultra` (eevee `9170293` added Codex's `max` and `ultra`, which Codex 0.162's models list,
  and `CodexServer::configured_effort` for Provider default); an effort Codex lists outside them,
  such as `none`, is refused before the prompt, where the native adapter sends any name. As
  natively, a turn sends only an effort its model lists: Codex 0.162.1 runs a turn whose model
  doesn't list its effort without an error (seen 2026-12-21).
- **The sandbox's network.** eevee says the workspace sandbox's network access on the app-server's
  command line, where the native adapter leaves it to the user's config; the bridge says Codex's
  default, off (`-c sandbox_workspace_write.network_access=false`), whatever the config says.
  Matt's config doesn't set it, so his chats see no change.
- **Who Codex sees.** `initialize` names the client `eevee`, not `prompting_time`, so the user
  agent `health` reports, and Codex's own records of the client, say eevee.
- **The app-server's folder** is Prompting Time's Application Support folder (where the
  transcripts' folder is), not the app's working folder; no thread runs there.
- **A context budget change** lets the thread's session go and resumes the thread with the new
  budget; the native adapter first checks the thread is idle and waits for Codex to unload it
  (`thread/unsubscribe`). Only Codex 0.153.4 takes a budget at all.
- **A start's failures:** a turn Codex refuses (`turn/start`'s error) fails `codex-turn-start-failed`,
  not `rpc-<code>-<message>`; both `MayHaveDispatched`. What eevee refuses before `turn/start`
  is `NotDispatched`.
- **A line the native adapter couldn't read** (a required field missing from an item or request
  eevee did read) fails the turn and interrupts it; natively it stops the whole app-server. A
  steer naming another turn is refused before it reaches Codex.
- **Sub-agents** come from eevee's events: a thread Codex starts, a `collabAgentToolCall`, and a
  `subAgentActivity`; the native adapter also asks Codex about a sub-agent it hasn't seen
  started (`thread/read`, shown as `resolveIdentity`) and checks each one's depth.
- **Transcripts** go in `eevee-transcripts/`: the app-server's lines in a folder of its own, and
  each chat session's in another, removed a week after they last changed, as Claude's.

## Removing the native adapters (2026-12-22)

Matt removed all three native adapters at once, on Codex's switch day rather than a week after
each switch; a rollback is a `git revert` of that commit, which brings back the adapters and
`engine.<cli>` with `"native"` as its default, so a reverted build runs every chat natively until
config.json sets a CLI's `engine` to `"eevee"` again. What went: `providers/{claude,codex,devin}.rs`,
`claude/protocol.rs`, `codex/context_budget.rs`, `codex_children.rs`, `process.rs`, the tests that
ran only on them, and config.json's `engine` key, which config.json now refuses as an unknown
field. `command.rs` stays: health checks and plugins start commands with it.

What the bridge still used moved under `providers/eevee/`, unchanged: Claude's and Devin's health
checks (version and login, `health.rs`), Claude's tool-call text (`claude_operations.rs`),
Codex's item, question, and approval-scope readers and its one budget version
(`codex_lines.rs`, `codex_operations.rs`), and Devin's bounds, session-id check, and
`configOptions` reader (`acp.rs`). The constants it took from the adapters (start and interrupt
waits, a turn's bounds) are its own now. The error codes the chat named only for the native
Claude adapter's protocol failures were dropped, as nothing produces them;
`claude-result-failed-or-deferred` stays. The tests that switched engines mid-conversation
became restart tests on eevee alone.

## Not in scope

Running PT's chats in the cloud (possible later with eevee's provider sessions, but PT's chats
need the user's project folders); a model picker in Golem's chat or Whooper's asks (each product
wires eevee's new per-turn options itself, later).
