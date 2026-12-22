# Provider protocol evidence

This document records version-specific observations that gated Prompting Time's own provider
adapters. It contains no credentials, existing conversation content, private paths, or account
identity. Since 2026-12-22 every chat runs on eevee's sessions (`providers/eevee.rs`), which were
ported from those adapters; the adapters and the tests named below are gone, and the records stay
as what the bridge's behavior rests on.

## Devin CLI 3000.11.234 ACP adapter (2026-12-02)

Read-only and minimal probes of `devin acp` established the boundaries the adapter relies on.
`initialize` reports `loadSession`. `session/new` with `_meta: {"cognition.ai/persistOnCreate": true}`
returns a slug session ID and keeps the session before any prompt, so a later process's
`session/load` finds it; without that flag a session with no prompt is not kept. `session/load`
replays history as `session/update` notifications before its response; the adapter discards them.
A prompt streams `agent_thought_chunk`, `agent_message_chunk`, `tool_call`, `tool_call_update`,
`usage_update`, and `session_info_update`, then answers `session/prompt` with `stopReason`
`end_turn`. A shell command in Devin's default mode first sends `session/request_permission`
with `allow_once` and `reject_once` options; rejecting it produced a failed `tool_call_update`
marked rejected, and the turn still ended with `end_turn`. `session/delete` removed the probe
sessions. Hermetic adapter tests cover creation, loading, streaming, approval, interruption,
and a missing session against an invented stand-in.

## Codex CLI 0.153.4 context-budget startup (2026-10-02)

The initialize response contains a User-Agent, not the CLI's `--version` output.
With this integration's client name, the native server reports `prompting_time/0.153.4`;
an inherited desktop origin label can instead produce `Codex Desktop/0.153.4`.
The adapter previously rejected both forms before creating a numbered-budget session.
It now recognizes these two literal prefixes alongside the existing native/CLI forms,
while still requiring exactly version `0.153.4`. Unknown product names, missing versions,
neighboring releases and supported versions appearing only in client metadata do not
authorize an override. Provider default is unchanged.

Hermetic adapter checks exercise initial configuration, loaded change/reset, session
isolation and rejection before dispatch. Two bounded native production-adapter probes,
one per observed origin label, each created a fresh 300k session, streamed the exact
invented response, reached successful completion, archived only the owned probe session
and shut down successfully. Neither existing conversations nor global settings changed.
These are configuration and normal-turn checks, not high-context compaction or native UI
acceptance.

## Codex CLI 0.153.4 child integration (2026-09-08)

Version-matched generated schemas and tagged source distinguish activity observations from
native child turns. `subAgentActivity` includes `completed`; paired item-start/item-completion
notifications share the activity identity and do not each represent a new child transition.
`interacted` and `interrupted` report operations, not independently confirmed child termination.
Metadata-only `thread/read` supplies authoritative parentage; display paths do not.

The application adapter resolves missing ancestors before publishing early child starts and
routes native child lifecycle, permission, and question events to the canonical child under its
owned root. Requests retain their exact native thread and turn. Ended turns are sealed, while a
later native turn can reactivate the same child. This does not import child transcripts or promise
independent child sessions. Root completion with active descendants remains fail-and-cleanup.

Two focused canonical application gates passed with inherited Astra and unchanged permission
policy: recursive root/child/grandchild completion (28.52 seconds), and child command denial then
approval (50.02 seconds). The latter validated the entire normalized command, exact temporary
target and content, canonical child owner, and native tuple before allowing once. Denial left no
target; approval produced exactly the expected content. Both runs durably acknowledged the
response and completed root and child. Both tests shut down owned application/provider resources
before assertions. These are application API tests, not native UI acceptance.

After the ordering and cancellation review fixes, both gates were rerun together and passed in
73.87 seconds, with the same exact-control and three-level completed-ancestry assertions.
The final source checkpoint `7a485c8`, including canonical input history and discovery request-ID
admission, passed both gates again in 66.70 seconds.

Hermetic checks cover structured child answers, stale requests, sibling/root isolation, FIFO
controls, root output attribution, and response-write/terminal/acknowledgement ordering. A response
write before dispatcher receipt of a terminal is not proof of provider semantic acceptance.
Known live child cleanup requests exact interrupts and waits for terminal evidence; missing
evidence remains a bounded cleanup failure rather than fabricated completion.

## Cross-provider application switching (2026-09-07)

The projectless application switching smoke passed with Codex CLI 0.153.4 using Astra and
Claude Code 2.1.205. It exercised Claude → Claude → Codex → Claude through the canonical
application APIs: an invented marker was recalled exactly on each subsequent turn, the original
Claude session was resumed, and four run audits recorded the selected providers. The focused
test passed in 15.11 seconds. No application code or model settings changed for this verification.

The earlier Codex 0.144.1 attempt failed because Astra required a newer CLI. Upgrading the CLI
resolved that failure; it was not an invalid model or adapter parsing defect. This result verifies
the tested switching flow, not every Codex 0.153.4 feature or native UI/notification delivery.

## Claude Code 2.1.205 (2026-09-04)

Authenticated probes establish the direct CLI boundaries below. The previous unauthenticated run
was inconclusive; it did not demonstrate unsupported behavior. Production adapter implementation
and application acceptance are separate from this protocol evidence.

| Behavior | Result | Sanitized evidence |
| --- | --- | --- |
| Two turns on one long-lived session | Pass | One session returned the requested ONE and TWO responses. |
| Completed-turn process restart and context recall | Pass | A resumed process returned an invented marker supplied only before restart, with the same session ID. |
| Interrupt and resume | Pass | Interruption produced terminal evidence, then the same session resumed successfully. |
| Stdio mutation denial and approval | Pass | Write was held before mutation; denial left no file. A separate approved request wrote exactly PROBE to the validated owned target. |
| Stdio single-select user question | Pass | AskUserQuestion accepted a selected option through updatedInput and returned BLUE. |
| Two Write calls in one assistant batch | Pass, serialized callbacks | Distinct tool/request IDs shared an assistant message ID. Denying the first released the second; approving the second created only its file. |
| Interrupt with permission pending | Pass | The held mutation did not run; shutdown invalidated the probe's response path. |
| One-level child output and lifecycle | Pass | Agent invocation, child-origin output, matching task start and successful termination were observed. |
| Depth-two identity and lifecycle | Pass | A nested Agent invocation attributed to the child linked to a distinct grandchild task; both tasks emitted successful termination. |
| Grandchild text forwarding | Not observed | The nested invocation and lifecycle arrived, but no output carried the grandchild invocation's parent_tool_use_id. |
| Legacy deferred denial and resume | Failed probe | A valid deferred Write was captured, but the restarted stream did not produce a result before its 120-second deadline. |
| Restart after initialize, before any prompt | Unsupported | A focused probe exited with native session not found in 0.85 seconds. Initialization alone did not create a resumable transcript; the temporary positive assertion was removed. |

### Adapter and desktop integration evidence

The Rust `ClaudeAdapter` now implements the selected stdio transport and is registered by the
desktop app when its health check succeeds. Health accepts major 2 at or above 2.1.205, checks
`claude auth status --json` under bounded process and output limits, and parses only `loggedIn`.
Account identifiers and the complete auth response are neither logged nor persisted. The version
policy permits compatibility checks on newer major-2 releases; the full verification above is
specific to 2.1.205, and unknown or malformed runtime protocol data still fails closed.

The actual adapter passed two focused account-backed tests: streamed output with same-session
process restart/context recall, and denied/allowed exact temporary Write. These tests exposed
advisory `rate_limit_event` and `thinking_tokens` estimates; neither payload is persisted. The
adapter uses one process per active turn, default stdio permissions, empty settings sources, an
empty strict MCP config, and no model override. The legacy hook-defer/restart path is not used.

The compaction integration exposed a separate status regression on 2026-09-29. Installed
2.1.205 emits `system/status` with `status: "requesting"` before a model request when partial
messages are enabled. This is ordinary progress, not compaction or terminal evidence. The adapter
accepts it without creating a compaction event; malformed identities and unknown status values
still fail closed. Hermetic actual-adapter tests cover requesting before streamed text, interleaved
compaction, successful results, and missing or failed results. This evidence does not establish
authenticated high-context compaction or recover the discarded envelope from a past failed run.

A follow-up audit of the installed 2.1.205 schemas identified three more non-terminal
system messages: `api_retry`, `notification`, and `memory_recall`. The adapter validates their
session/UUID and native field types, then discards them. Native retrying continues without a host
retry or prompt replay; display text and recalled memory paths/content never enter the timeline.
This follows Claude's [native retry contract](https://code.claude.com/docs/en/headless#handle-api-retries).
Version-matched fixtures preserve native edge cases such as fractional delays and repeated retry
counters, and require a real successful result even after these notices. EOF and failed results
still fail the turn. These are static-source and hermetic adapter checks, not authenticated
end-to-end acceptance or attribution of an earlier discarded failure envelope.

System events that change the model, retract messages, or stop continuation are not silently
discarded. Unimplemented model-fallback/refusal and informational events remain failures with
literal subtype-specific diagnostic codes. Unknown system types retain the generic safe code;
malformed advisory payloads have their own static reason code. No native subtype or payload is
copied into an error message dynamically.

Failure diagnostics retain selected, statically allowlisted Claude reason codes in the existing
terminal event and its displayed text. Generic error categories still control failure policy;
unknown error strings remain generic. Raw native frames, settings, and arbitrary error text are
not retained to explain a failure. A secondary shutdown error does not replace an already recorded
failure cause; shutdown errors still fail otherwise successful or interrupted turns. Adding a
diagnostic never retries or replays the request.

### Command-list refresh compatibility (2026-10-02)

Claude can push `system/commands_changed` asynchronously when available skills change,
including before the first prompt. A metadata-only native 2.1.286 probe emitted it after
an invented temporary skill was edited. A second probe forwarded the same native event
through the production adapter and reproduced `claude-unsupported-system-envelope`.
The previously reported conversation's discarded frame remains unavailable; this reproduces
a concrete cause of that error rather than identifying its historical payload.

The 2.1.205 and 2.1.286 schemas establish that this is command-list metadata, not execution,
transcript, compaction or completion evidence. The adapter validates the owned session,
event identity and command field types, then discards the metadata without retaining names,
descriptions or aliases. It accepts the notice while awaiting initialization/settings and
during a turn, without extending the startup deadline or replacing required native responses.
Other unimplemented system events still fail; selected known types now retain literal
subtype-specific reason codes while arbitrary subtype text stays generic.

The exact live production-adapter reproduction passed after the fix: the native command-list
push was observed, the invented prompt returned the exact response, successful completion was
observed and owned cleanup succeeded. The probe delayed its invented prompt until the native
notice arrived; it did not inject a frame, replay a user conversation, enable tools or persist
a native transcript. Hermetic checks additionally cover both startup interleavings, malformed
metadata and identity, missing/failed results, cancellation and private-safe failure codes.
This verifies the reproduced metadata boundary, not every possible Claude system event.

### Limited Claude 2.1.286 verification (2026-10-01)

With authentication restored, a bounded no-tools probe through the production adapter returned
the exact requested synthetic response in two fresh sessions using Provider default context.
Both observed turn start, streamed text, a successful terminal result, and successful cleanup.
These two probes recorded only statically allowlisted protocol labels, not native payloads.
An earlier identical-prompt check without that stream instrumentation failed with
`claude-unsupported-system-envelope`; its discriminator was not recovered. The two successful
checks do not establish that the intermittent protocol failure or the earlier reported run is fixed.

An explicit 300k probe previously failed before dispatch with `UnsupportedContextBudget` because
the numeric-context contract then allowed only 2.1.205. The source now allows numbered budgets for
exactly 2.1.205 and 2.1.286, with hermetic fixtures covering launch/change/reset settings,
environment overrides, and malformed effective-settings readback for both versions. Provider
default retains the baseline compatibility path. A subsequent 300k probe through the production
adapter passed the unchanged effective-settings checks, streamed the exact synthetic response,
observed successful completion, and cleaned up successfully. This is configuration and normal-turn
evidence, not high-context compaction proof. No tools, saved-session resume, or desktop UI flow
was exercised by these probes, and no existing conversation was replayed.

### Application composition evidence

Hermetic application composition tests exercise projectless automatic selection and explicit
Claude override, persisted native-session resume after app reconstruction, canonical approval IDs
and question answers, stale response rejection, and completed depth-two sidebar ancestry. Existing
provider-switch tests cover handoff and fallback policy. Desktop tests verify that availability and
registered capabilities agree across authenticated, missing, unsupported, and malformed states.

Separate opt-in `live_app_` tests exercise canonical application APIs for repeated projectless
turns and Claude → Claude → Codex → Claude continuity, exact-file denial/approval, and recursive
child/grandchild completion. Exact-file denial/approval and recursive completion passed against
Claude 2.1.205. Recursive execution exposed `system/task_updated` terminal patches before their
`task_notification` bookends; the adapter now validates these patches without treating them as
completion. The initial switching run reached Codex and failed with a newer-CLI requirement;
the subsequent upgrade and successful switching check are recorded above. These tests do not
constitute native UI or notification evidence.

Claude advertises streaming, permission/question responses, interruption, resume, and child
hierarchy, but not steering. Multi-select questions are safely declined; duplicate question text
fails closed. Native task IDs establish ancestry and status, not independently resumable child
sessions. Grandchild text remains absent from the observed depth-two protocol stream. Cancellation
before the first prompt is kept fresh in-process, but restarting the app in that narrow state can
leave a missing native transcript and require a new conversation. Completed and interrupted prompt
sessions have resumed in the focused live probes. No replay/fallback policy is added for missing
native sessions, and private resource import remains outside this milestone.

### Probe boundaries

The ignored `claude_protocol` tests use only owned processes and fresh mode-0700 directories,
invented prompts, disabled filesystem setting sources, and an empty strict MCP configuration.
Workspace paths are canonical at creation: the CLI canonicalized a temporary-directory symlink,
which originally caused a false path mismatch despite matching canonical parents. Exact target and
content validation remains mandatory; an unrelated file with the same basename is rejected.

No-tool probes allow no tools; child probes expose only Agent. Stdio probes expose Write and
AskUserQuestion, use `--permission-mode default --permission-prompt-tool stdio`, and add no allow
rules or permission updates. Each process disables Chrome and has a USD 0.50 budget. Each operation
retains one absolute 120-second deadline. Normal and panic cleanup stop and await only the owned
process, bounded to ten seconds.

### Validated control and lifecycle semantics

The [public SDK transport](https://raw.githubusercontent.com/anthropics/claude-agent-sdk-python/main/src/claude_agent_sdk/_internal/transport/subprocess_cli.py)
and [control implementation](https://raw.githubusercontent.com/anthropics/claude-agent-sdk-python/main/src/claude_agent_sdk/_internal/query.py)
describe the stdio mechanism verified here. Initialize completes before the user message. An
incoming `control_request` carries `request_id` and `request` with `subtype: can_use_tool`,
`tool_name`, `input`, and `tool_use_id`. A matching `control_response` returns a success envelope
whose inner response is either `behavior: deny` with a message, or `behavior: allow` with the
validated `updatedInput`. No globally relaxed permission mode is needed.

The question response preserves the received questions and adds an answers map keyed by question
text. Only single-select was exercised live; the adapter safely declines multi-select and rejects
duplicate question text in hermetic tests.
See the [user-input documentation](https://code.claude.com/docs/en/agent-sdk/user-input).

Holding the first callback while waiting for a second timed out. The follow-up verified that both
Writes belonged to one assistant message and that answering the first released the second. This
establishes serialized permission checks for the observed batch, not concurrent outstanding
callbacks. Separate hermetic runtime tests cover application request arbitration and cancellation;
application composition tests cover stale-response protection through canonical approval IDs.

Child correlation uses `system/task_started` task/session/tool IDs and
`system/task_notification` with matching identity and status `completed`. A spawn acknowledgement
is not termination. Root success is held until required child evidence arrives under the original
deadline. The nested Agent block's `parent_tool_use_id` identifies its owning child invocation;
its own tool ID links to the grandchild lifecycle. Task IDs are native task identity, not proof of
independently resumable sessions. Top-level output remains required, while recursive hierarchy and
status do not depend on grandchild text forwarding. Observed `task_updated` patches carry
`status=completed` and `end_time`. The installed 2.1.205 source registers tasks and emits
`task_started` before updates, then emits the terminal notification after its update. Updates
require a declared task but may precede tool/parent materialization. Only terminal consistency
evidence is retained; patch descriptions/errors are discarded, and a patch cannot replace a
missing notification. Unknown fields/statuses, undeclared identities, and conflicting terminals
fail closed. Top-level `tool_progress` exists in the SDK schema but was not observed in these
recursive app runs and remains outside the verified adapter envelope set.

The legacy defer/deny/resume probe remains as an explicitly unverified path. The
[hooks documentation](https://code.claude.com/docs/en/hooks#defer-a-tool-call-for-later) also limits
defer to a single tool call; it cannot replace general permission callbacks for a batch. The
demonstrated stdio flow is the selected approval boundary.

Run supported live acceptance separately from the known legacy failure:

```text
PROMPTING_TIME_LIVE_CLAUDE=1 cargo test -p prompting-time-core --test claude_protocol -- --ignored --nocapture --test-threads=1 --skip live_deferred_approval_can_resume
```

Synthetic regressions validate the probe's rejection and correlation logic; they are not live
evidence. Adapter, application, and native UI checks remain distinct evidence boundaries.
