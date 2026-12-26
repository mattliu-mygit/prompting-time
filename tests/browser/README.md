# Browser layout regression

This Vite-only fixture renders the real App, store, timeline, composer, All work list,
and inspector with invented data. It never connects to Tauri or providers and is
not included in the production entry point. Type-check it with
`pnpm exec tsc --project tests/browser/tsconfig.json`. Use an installed Playwright CLI or
the Codex Playwright wrapper; no browser test runner dependency is required.

`pnpm check:browser` (`scripts/check-browser.js`) runs the measuring checks below in the
installed Google Chrome: it serves this fixture, does the clicks each one needs, such as opening
Chats · no folder or the inspector, and fails if any check throws. Its `knownFailures` names the
checks that fail on main today and why. The keyboard and focus walkthroughs below stay manual.

Start `pnpm dev` from the repository root. Run the following from
`output/playwright/` to contain generated artifacts:

```sh
playwright-cli -s=layout-check open http://localhost:1420/tests/browser/layout.html
playwright-cli -s=layout-check resize 1280 720
playwright-cli -s=layout-check snapshot
```

The inspector starts closed. At this width, open **Show inspector** using its fresh
snapshot ref before running the long-pane check:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-layout.ts")).checkLayout()'
```

Using fresh snapshot refs, open **Chats · no folder** in the sidebar, expand Synthetic
conversation 0, and select Synthetic child 0. Confirm the selected tree item and repeat
the measurement as `checkLayout([".inspector-pane"])`: a child shows only its captured
activity, one item here, so its timeline has nothing to scroll. The check throws if the
shell/composer escape the viewport or a pane it names cannot scroll internally; the
sidebar's sections have their own check, under All work. Close only this session with
`playwright-cli -s=layout-check close`, then stop the dev server you started.

The fixture also supports folder-first creation entirely in browser memory. Open
New chat, which asks where the agent should work, and verify Another folder… creates an
empty `project` chat with Best fit selected and focus in Message. No folder creates `New
chat`; with `?work=1` the recent chats' folders come first. Expand Advanced to inspect
the worktree and routing overrides; Cancel/Escape return focus to the New chat trigger. Collapsed options are excluded
from keyboard navigation.

Reload the fixture with `?folder=cancel`, `?folder=error`, or `?folder=non-git` to
exercise simulated picker cancellation, actionable failure, or direct directory
selection. These synthetic cases neither display a native picker nor touch the
filesystem. New conversations have an empty timeline; run the existing long-pane
layout check on the original synthetic conversations.

## All work

Use `?archived=1` for two invented archived chats, one whose worktree was removed. "Archived · 2"
sits between All work's sections and Plugins; a click opens the list, and Restore moves a chat to
the top of the list, opens it, and shows a notice; the one whose worktree was removed says it was
rebuilt.

Use `?work=1` for invented root conversations across three projects and in every
status. All work shows the roots waiting on you first, under "Needs you", then one
folded "Chats · <project>" section per project and "Chats · no folder"; open a section
by its heading, and it stays open after a reload. Needs you shows only while something
needs you: without `?work=1`, no chat waits, so the sidebar has no Needs you. Combine it with a chat scenario, such as
`?work=1&chat=reading`, for timeline content. Command-J moves to the next
root waiting on you; Command-K opens the palette; Control-K stays the text field's.

The sections work like VS Code's sidebar panes: the folded ones' headings stack at the
bottom of the sidebar, and the open ones share the space above them, each scrolling on its
own. With `?agents=reviews&work=1` at 1440 × 900, where Needs you is longer than its space,
measure them:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-sidebar-panes.ts")).checkSidebarPanes()'
```

The check throws unless every heading is on screen, the stack of folded ones reaches the
bottom, and each open section with more rows than room scrolls on its own. Open a Chats
section from the stack and repeat: it takes only the space its rows need, and Needs you keeps
the rest. Resize to 1440 × 640 and repeat: the open sections share the space evenly, and each
scrolls.
Tab reaches every heading, and Enter or Space on one opens or folds its section with the
focus staying on it.
Each tree is one Tab stop: a row's ⋯ takes none, and Shift+F10 or the context-menu key on the row
opens it.

Add `&plugins=4` to `?agents=v2&work=1` for four plugins, as on a Mac with Wooper, Golem, Rotom,
and Trubbish. At 960 × 600 and 768 × 480, `checkNeedsYouRoom()` in the same module throws unless
Needs you keeps room for three rows, and the Plugins section keeps its heading and Add plugin on
screen with its rows scrolling between them; the folded stack scrolls in a window that short.
`checkSidebarWidth()` in `check-sidebar-width.ts` narrows the sidebar to the resize edge's 220 px
minimum and throws unless it gets that narrow with nothing reaching past its right edge;
`scripts/check-browser.js` runs both in Chrome and in Playwright's WebKit, where the search
field's wider built-in width once held the sidebar at 383 px.

## Plugins

The sidebar ends with a small Plugins section: one row per installed plugin, with its name, its
status words, and a ⋯ menu (Poll now, Pause or Resume, Stop or Start, Settings, Logs), then
"Add plugin…", which opens the install menu. Use `?agents=none` for no plugin installed: the
sidebar shows "Nothing needs you" in Needs you's place, and the Plugins section shows only its heading and Add plugin, whose
release archive choice opens the install dialog on a synthetic archive (its install is refused to
show the message) and whose folder choice a synthetic folder. The palette's "Add plugin" commands
do the same.

Use `?agents=1` for an invented Wooper in the Plugins section, running with its next poll at
3:45 PM, whose status prints status format 2 as `wooper-status --json` does; combine it with
`?work=1` for a full All work list. Clicking Wooper's name opens its page at `/` (see Wooper's
reviews for the build it needs) and folds the sidebar to a rail on the left: "»" and "All work", or
"All work · N waiting on you" with `?work=1`, turned 90 degrees. The header shows Wooper's name, its
status words, and a ⋯ menu (More) with its controls, Settings, and Logs; Settings and Logs open in
the main view, and Open page in the same menu goes back to the page. Clicking the rail unfolds the
sidebar and leaves Wooper's page in place; choosing a chat shows the chat. In Settings, change a
value and Save. Set "Stop a poll after" below 5 to see the form say "Must be at least 5." beside it
and keep Save off, or set it to 7.5, which is in range, to see Wooper's refusal. Pause, Resume, Stop,
and Start change the invented Wooper in browser memory; Pause turns the row to "Paused" with
Resume, and Stop asks first. `?agents=missing` shows Wooper stopped for a missing program.
`?agents=confirm` opens the submit confirmation over the app with an invented request, and
`?agents=mentions` opens it on Wooper's refusal for an @-mention first, which shows the exit code
and Wooper's own words with no way to send. The fixture answers in browser memory and runs no
plugin.

Opening a plugin's page, Logs, or Settings from the keyboard moves the focus into what opened: the
page's frame, or the chosen tab. `checkPluginFocus(selector)` in `check-plugin-focus.ts` checks it
after `scripts/check-browser.js` opens Fixture runs with Enter on its Needs you row and on its name,
from the palette, and with ⋯ → Settings or Logs, in Chrome, and from its name in WebKit. Logs and
Settings have "Back to the page" above their tabs.

## Status format 2

Use `?agents=v2` (with `?work=1` for chats too) for an invented "Fixture runs" plugin beside
Wooper; both print status format 2. Its row in the Plugins section reads "Running 1 evaluation".
Needs you is one list: the red blocker "Codex is signed out" ("blocks every job · Fixture runs"),
then two runs whose line reads "Run failed · Fixture runs", Wooper's "add a retry policy for
uploads" ("Needs a look · Wooper"), and one "Review needed · Fixture runs", then, with `?work=1`,
the chats waiting on you. Its Running run and six Done runs stay out of the sidebar; they are the
plugin's page's to show (the palette's Work group still finds them). Command-J steps through the
blocker, those four items, and the waiting chats. Each row's ⋯ menu opens on a click: Rerun moves
a run to Running, except "Score last week's sessions", which Fixture runs refuses while Codex is
signed out, Delete run opens the confirmation with the invented request and deletes the run
after Confirm, and the blocker's Check providers clears it. Everything answers in browser memory.

A notice, such as that refusal or a confirmed action's "Sending…", shows at the top right under the
header. With one up, at 960 × 600 and 1440 × 900, `checkNoticePlacement()` from
`/tests/browser/check-compact-layout.ts` checks that it covers none of the composer's or a save
bar's controls.

Each Needs you row has a checkbox in its icon's place, shown on the open or focused row and on every
row once one is checked; pointing at a row shows none. Check one (or press x on the focused row),
Shift+click another for the rows between, or press Command-A on a row for all the chip lists;
Escape unchecks them. The bar at the bottom of the sidebar says "N selected" with Hide, and the
row actions every checked item offers when all are Fixture runs items: check both failed runs for
Rerun and Delete run, add "Tighten upload retries" and only Delete run is left, add the blocker or
a chat and only Hide. Rerun on both failed runs ends with "Rerun ran on 1, failed on 1" and Fixture
runs' words; Delete run opens one confirmation for all of them, "2 items", listing each run's
title over its invented request, deletes them all on Confirm, and deletes none on Cancel; Hide
shows "Hid N" with Undo.

With `?agents=v2&work=1`, chips above Needs you read "All 7", "Chats 2", "Fixture runs 4", and
"Wooper 1"; a click on one lists only its entries, and the choice stays after a reload. Under
Chats, a search finds only chats; under a plugin, only that plugin's entries. Hide in any row's ⋯
menu, a chat's included, takes the entry out of Needs you and shows "Hidden <title>" with Undo; the
folded "Hidden · 1" at the end of Needs you opens on a click to the entry with Show again. The
fixture's items keep their times across reloads, so a hidden one stays hidden after one.

Clicking a row, or Command-J landing on one, opens the plugin's page, which speaks page protocol 2
and needs no build: the server serves `tests/browser/plugin-page-v2/` at `/plugin-page-v2/` with the
headers of `pt-plugin://`. The page says `ready`, shows the route it was opened at (`/runs/<id>` for
a run, `/providers` for the blocker), and reads the status with `call`. Opening another row sends
its route to the same page without reloading it. Delete this run opens the confirmation and, after
Confirm, the page shows "deleted <id>" and "Changed: runs/<id>/run.json", since the fixture sends a
pluginChanged event for each action that changes something. Call an undeclared action shows
Prompting Time's refusal, "Fixture runs declares no rm-everything action." Rerun this run on a
failed run moves it to Running, so it leaves Needs you, and Prompting Time opens the next item
there in the same page. Opening a row, or Command-J landing on one, folds the sidebar to its rail.
Clicking "Fixture runs" in the Plugins section opens the page at `/`.

`?agents=confirm` at 960 × 600 and 1440 × 900: `checkPreviewWrap()` in `check-preview-wrap.ts`
throws unless the "exactly this" preview wraps its long lines rather than scrolling sideways, and
the note under it keeps a gap from its bottom edge.

## Wooper's reviews

Use `?agents=reviews` for invented Wooper reviews, which its status lists as format 2 items in
Wooper's groups, beside the reviews its page reads. Wooper's row reads "Can't review · Docker
isn't running" in red, and Needs you starts with the blocker "Docker isn't running", whose ⋯ menu
runs Poll now. "Needs you" then lists six reviews ready to approve, three that need a look, and two
failed ones, each with that reason and "Wooper" on its gray line, and scrolls on its own;
acme/widgets#106 says approve once CI passes, but its one finding is a question, so it needs a
look. Reviewing, Waiting, and Done stay in Wooper's page; the chats are folded at the bottom.
The sidebar's Search finds a review under Needs you by its title, its number ("#101"), its
author ("@lin-w"), or its repo's short name. Each review's ⋯ menu runs Retry, Skip,
or Remove with `--item <run>`; a notice names what ran. Drag the sidebar's right edge to resize
it; the width stays after a reload.

A review opens in Wooper's page, which needs a build: start the server with
`PROMPTING_TIME_FIXTURE_PAGE` set to a built plugin page folder, such as Wooper's `page/dist`
after `npm ci && npm run build` in its `page/`, and the server serves it at `/plugin-page/` with
the headers the app's `pt-plugin://` scheme sends. The page speaks page protocol 2 and draws the
review, its header (versions, Skip, Remove, Rerun review, and the new-commits banner on "add a
retry policy for uploads"), and failed reviews ("keep only shared types in the core package" has
Wooper's reason and an earlier answer) itself. Submit review opens the confirmation with the
request built from the drafts. The fixture sends no pluginChanged events for Wooper, so a change
shows after the next status read. None of this shows how WKWebView treats `pt-plugin://`.

`?agents=readme&wooper=/@fs/<Wooper checkout>` is what `scripts/readme-screenshots.js` takes the
README's images from: the fake host in that checkout's `page/src/fakeHost.ts` answers Wooper's
status and every action its page calls, with the reviews of Wooper's own fixtures, its manifest
gives Wooper's actions and groups, and the `?agents=v2` plugin sits beside it titled Golem. The
server must serve that checkout (`server.fs.allow`) and its built page
(`PROMPTING_TIME_FIXTURE_PAGE`); the script sets both.

## Cut text

`checkTruncation()` in `check-truncation.ts` throws when text that an ellipsis cuts has no title
on it or around it, nor an aria-label, to show the whole of it when pointed at.
`scripts/check-browser.js` runs it at 960 × 600 on
`?labels=long&work=1&agents=v2&plugins=4&archived=1` with Archived open, where the
"Chats · example-org/widgets on release" heading and long chat titles are cut.

## Settings

`checkSettingsLayout()` in `check-settings-layout.ts` throws unless Settings opens on General, its
cloud row stays compact inside the column, and, with `marks: true`, each job's mark pairs a
text-sized icon with readable words. `scripts/check-browser.js` runs it with `?keys=missing`, whose
provider has no key, and with `?signin=needed`, whose provider's Check says it needs sign-in, after
pressing Check.

## Headings

`checkHeadings()` in `check-headings.ts` throws unless the window has one h1 and no heading sits
more than one level below the heading before it. `scripts/check-browser.js` runs it on
`?chat=approval` with the inspector open (its sections are h3s under "Inspector"), on Settings
with `?keys=missing&cloud=connected`, and on Fixture runs' Settings from ⋯ → Settings, whose
sections are h2s under the plugin's name.

## Chat readability and streaming

Use `?chat=reading` for a formatted coding answer, a table/code block, compact activity,
and a nested agent tree. `?chat=approval` adds a pending request, and `?chat=failure`
adds a classified failure. Approval responses remain unsupported: these are visual
and disclosure fixtures, never command execution.

Use `?chat=stream` for a long history and a manually advanced final reply. To append
a synthetic paragraph and invalidate the real store, run:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/chat-fixture.ts")).advanceChatStream()'
```

Scroll upward before advancing; confirm the reading position stays stable and Jump
to latest restores following. Expand activity and diagnostics using fresh refs.
Diagnostics contains 150 invented notifications to exercise independent paging and
eviction. It must not load on chat refresh; inspect its counter with:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/chat-fixture.ts")).chatFixtureStats()'
```

Inspect desktop and narrow-window screenshots, keyboard navigation, code/table
overflow, message/code copy feedback, and visible approvals/failures. The long-pane
measurement helper applies to the original layout fixture, not short chat scenarios.
None of these checks establishes native Tauri UI acceptance.

Use at least 960 × 600, the native minimum window size, and a wide 1440 × 900 view.
After editing this fixture, restart Vite and reload before dynamic-import streaming
checks: hot-reloaded module URLs can otherwise leave the console importing a separate
fixture instance with no store listener.

## Composer conventions

### Context budgets

Use `?composer=send&thinking=controls&context=controls` for invented per-conversation
context budgets. The fixture records preferences and submissions in browser memory;
it does not apply a native setting, count tokens, or invoke compaction.

The fixture gives each root an invented context, so the ring shows by Send. Open the
ring: its popover's Compacts at line must offer Default and 200k–500k, with 300k
checked first, and the draft stays after changing conversations; the picker no longer
offers Compacts at while the ring shows. Submit at 500k and inspect the frozen request with
`contextBudgetFixtureStats()` from `/tests/browser/context-budget-fixture.ts`.
Use `failNextContextBudgetSave()` to reject the next save, and
`holdNextContextBudgetSave()` / `completeContextBudgetSaves()` to check that pending
saves block new sends. A failed save must retain the previous preference and draft.
Repeat with `?composer=steer&thinking=controls&context=controls`: a setting change
must not add context configuration to steering. Recorded children remain read-only.

With the ring's popover open, run `checkContextBudgetLayout()` from `/tests/browser/check-context-budget-layout.ts`
at 1440 × 900, 960 × 600, and 768 × 480. The last size approximates the minimum
window's available content at 125% zoom; it is not a native-WebView zoom test.

From the same fixture module, `beginSyntheticCompaction()` reports invented active
status; `completeSyntheticCompaction()` clears it and adds one completion, including
when no start was emitted. `clearSyntheticCompaction()` clears status without claiming
success. Replaying the same synthetic boundary must not add another completion or
clear a newer active status. These calls test UI projection only; the Rust/native
tests own event attribution, persistence and cross-run deduplication.

### Thinking preferences

Use `?composer=send&thinking=controls` for invented thinking settings and provider
configuration. The picker's Effort line lists Auto and Provider default first.
Before the first synthetic send, only common requested levels are available. Send a coding request on Codex to reveal its invented Xhigh choice;
switch to Claude and confirm the stale Codex-only choice is not advertised there.
After a synthetic Claude send, its invented Max choice becomes available. No
model, native configuration or Rust policy is invoked by this browser fixture.

Change the saved preference, navigate away and back, and confirm the choice stays
with its conversation. The latest turn decision must remain separate from the next
preference. Check the setting also during `?composer=steer&thinking=controls`:
steering must not include thinking configuration. Read captured calls with:

```sh
playwright-cli -s=thinking eval 'async () => (await import("/tests/browser/thinking-fixture.ts")).thinkingFixtureStats()'
```

Trigger a synthetic save error with `failNextThinkingSave()` from the same module;
the next selection must show an error and retain its draft and previously saved
preference. At 1440 × 900, 960 × 600 and 768 × 480 (the effective content size
of the minimum window at 125% zoom), with the picker open, run
`checkThinkingLayout()` from `/tests/browser/check-thinking-layout.ts` to check
that controls remain inside the composer, do not overlap, and do not overflow the
window. This is reflow evidence, not native WebView zoom acceptance. Inspect an
observed child: it must not expose the picker.

### Sending and editing

Use `?composer=send` for browser-memory acknowledgment and sent-message rendering,
`?composer=failure` to reject the send without clearing the draft, and
`?composer=steer` for synthetic steering. No provider process runs. Check Enter sends
once, Shift+Enter adds a newline, Markdown preview/edit preserves source and caret,
long drafts grow then scroll internally, and success clears/shrinks/refocuses input.
Preview and sent user messages should render the same safe Markdown; inspect exact
submitted text and call counts with:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/composer-fixture.ts")).composerFixtureStats()'
```

Composition events can be simulated for guard checks, but that does not establish
real macOS input-method acceptance in the native app.

For conversation drafts, use `?composer=send`: enter different Markdown drafts in
Synthetic conversation 0 and 1, switch between them, and verify each restores its
own text. Send one and verify only its draft clears. Reloading discards unsent
drafts because they are deliberately in memory only. Use `?composer=failure` to
verify failed submission still retains text after switching away and back.

Use `?composer=pending` to hold a synthetic send while switching conversations.
Return to the original conversation and confirm its editor remains disabled and
another Enter does not create a second submission. Complete the request with:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/composer-fixture.ts")).completePendingSubmissions()'
```

Only the submitted conversation clears. This fixture never calls a provider.
After editing the fixture, restart Vite before this check: hot-reloaded module
URLs can otherwise make the console release a different module's pending requests.

## Conversation and command palette

At 1440 × 900 and 960 × 600, type a draft, select part of it, and press Command-K.
The palette search input must receive focus. Escape restores the editor and its
selection. Search for another synthetic conversation, press Enter, and verify its
editor receives focus; returning through the palette restores the original draft.

Check ArrowUp/ArrowDown selection, no results, and that Control-K leaves the palette alone.
From Markdown preview, the Focus message command must restore editing without
changing raw text. New chat must close the palette before focusing its first
place; simulated creation focuses the new editor. Opening the narrow inspector
must focus its close button. Command-K must not open another dialog behind the
inspector or a creation/interruption dialog. Confirm no horizontal overflow and
that long palette lists scroll internally. Library behavior still needs these
browser checks; mocked DOM focus alone is not sufficient.

After installing new lazy-loaded dependencies, let Vite optimize them and reload
before acceptance. Capture fresh window errors so optimizer reloads are not
mistaken for a persistent production error.

For modal focus integration, use `?chat=approval`, type a draft, open Preview, open
Interrupt, then choose Keep running. After the dialog closes the composer's picker
must regain focus, with the preview/draft preserved. A real browser is necessary:
jsdom does not model native inert focus suppression or the same rendering schedule.

## Reading context and nested conversations

Use `?chat=stream` at 1440 × 900. Scroll to an earlier observation, expand tool
activity, and switch from Synthetic conversation 0 to 1 and back. Confirm the
same message remains at the same viewport offset and the activity stays expanded.
Repeat after advancing the synthetic stream while conversation 1 is selected.
If conversation 0 was following latest instead, returning should show the newest
output. Repeat at 960 × 600; window resizing may reflow text, but should not send
a reader to the end. Reading state is session-local, not a reload guarantee.

Use `?chat=orientation` for 240 paged messages. Load older messages explicitly,
read one outside the newest 80, switch away, advance the stream, and return.
The older message should remain visible; the same helper appends one new message
to conversation 0 without changing the older messages.

Use `?tree=nested` for durable root, child, grandchild, older completed child,
missing transcript, paged siblings, and deep long-name conversations. Select each
through the same sidebar rows, ancestor path, and palette. The header and transcript
must belong to the selected conversation, with no parent/sibling activity mixed in.
Provider-observed children explain why they are read-only and offer no Send,
Steer, Interrupt, routing, or archive control. Returning to the parent preserves
its draft, nondefault provider choice, Markdown preview, and reading position.

At 960 × 600 and 1440 × 900, open **Chats · no folder**, expand root and child, then
check actual geometry:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-conversation-tree.ts")).checkConversationTreeGeometry()'
```

Each generation must indent visibly, rows remain at least 36px high, and long deep
paths must not escape the viewport. Repeat at 125% CSS scale. Exercise tree arrow
keys, Home/End, Enter/Space, and collapse persistence across pane hide/show and
selection changes. The helper also exports `checkSelectedConversation` for exact
header and transcript-marker assertions.

The fixture exposes manual controls, with no timers or native/provider calls:
`addSyntheticChild`, `startNextSyntheticParentRun`, `advanceSyntheticChildActivity`,
`failSyntheticChildPages`, `archiveSyntheticRoot`, and `treeFixtureStats`, all in
`conversation-tree-fixture.ts`. Newly observed children must appear in an open
branch without toggling it; a later parent run must not remove the selected older
child. Reject a page, verify Retry, recover it, and page to Completed earlier child.
An archived root removes its cached descendants from active navigation. Reload
the fixture to reset it. These checks do not establish native child messaging or
historical transcript import support.

## Compact shell and composer

Use `?chat=reading` on the root conversation at 100% zoom, at 960 × 600 and
1440 × 900. The single app header should be 48–56px, the timeline should start
near its top edge, and the empty composer should contain a field and one footer:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-compact-layout.ts")).checkCompactLayout()'
```

Verify Preview/Edit preserves the raw draft and restores input focus. Errors and
blocked-send explanations show under the box.

Use `?composer=send&labels=long&profile=usageBalance` for Auto naming an invented last turn on
Codex ("Auto · Codex Synthetic codex Large High"), the longest mode chip (Workspace sandbox), the
context ring, and an unavailable provider whose diagnostic is as long as a real one. At 1024 × 768,
960 × 600 (the narrowest window) and 768 × 480, Send, the ring, and the picker must each lie
inside the window with nothing over them, and nothing in the composer may reach past its box's
right edge. Add `&ring=empty` for a conversation no turn has reported the context for: the ring
is empty ("Context: no turn has reported yet") and must stay visible too
(`checkComposerLayout({ emptyRing: true })`):

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-composer-layout.ts")).checkComposerLayout()'
```

Before the composer used Ditto's picker, the provider select grew to its longest option and
covered Send.

Use `?chat=reading&labels=long` to check an invented long root title and child
conversation name. The header remains one row and tree controls stay reachable.
Navigate to the child and back through its ancestor path using Enter; the parent
draft, preview, and reading position must survive the child visit.

Exercise Filter by keyboard, select Completed, fold the sidebar with « and unfold it from its
rail, and verify the radio selection persists. The filter narrows only the Chats sections and the
search's chats: Needs you keeps every blocker, item, and waiting chat, the funnel looks pressed, and
"Chats: Completed only · Show all chats" sits under the search. Search (the palette) stays in the header, and New chat
must appear only once, moving to the header while the sidebar is folded. Open More → Archive and cancel: focus returns
to More. Open Command-K from More and cancel: no stale menu item receives focus.
From Search, use the palette to fold the sidebar, then reopen it from header
Search; focus should return to the moved trigger. Repeat creation cancellation
and successful synthetic creation from both placements.

At 125% scale, repeat narrow inspector opening: it must paint above the inert
sidebar and keep keyboard focus inside. Browser scale checks are geometry
evidence only, not proof of native WebView zoom or macOS keyboard behavior.

## Tool operation history

On `?chat=tools` at 100% scale with details closed, measure directly visible running
and failed rows at 960 × 600 and 1440 × 900:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-tool-operations.ts")).checkToolOperations()'
```

The check requires compact rows, unchanged message typography, usable detail
targets (30px controls, Show details included),
and no page overflow. Repeat with `&tool-provider=claude`.

Use `?chat=tools` for invented read/search/command operations, a running operation,
a failed command, empty output, unknown outcome, bounded output, and a legacy
status-only record. Add `&tool-provider=claude` to exercise Claude attribution with
the same provider-neutral display contract. At 960 × 600 and 1440 × 900, verify
completed work groups compactly while running work and failures remain visible.
Open real details with the keyboard; check absent versus empty output, truncation,
literal output and copy feedback, and no horizontal viewport overflow.
Use `&tool-output=discarded` to verify empty retained output with truncation is not
misrepresented as a genuinely empty result. The fixture omits the native zoom
installation; use browser/CSS scaling for geometry checks, not the macOS shortcut.

The fixture exposes explicit controls without timers or provider execution:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/tool-operations-fixture.ts")).advanceToolOperation()'
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/tool-operations-fixture.ts")).failToolDetails(true)'
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/tool-operations-fixture.ts")).toolFixtureStats()'
```

Advance an open running operation and confirm it becomes completed without losing
its disclosure. Advance again to update its output under the same event ID. With
detail failures enabled, open an undisclosed operation, verify the error, disable
the failure, and retry. Hidden rows must not trigger detail reads.

Use `?chat=tool-history` for 180 messages with an operation at sequence 70. Load
older history, read that operation, type a draft, then advance it. Its status and
open detail should refresh even though it is outside the newest page, without
jumping to latest. Repeat while switched to another conversation and return.
The fixture records at most 32 recent page-request cursors for bounded-read checks.

## Comfortable readability

For message density, use `?chat=density` at 960 × 600 and 1440 × 900, at 100% scale.
It contains two invented exchanges with routine run updates. Before copy feedback
is open, run:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-message-density.ts")).checkMessageDensity()'
```

`measureMessageDensity()` in the same module reports geometry without asserting
the density limits. Check copy is visible without hover, sits beside the sender,
and works with Enter/Space. Success and rejected clipboard writes must show visible
status feedback without losing keyboard focus or creating horizontal overflow.
The messages' Copy buttons are one Tab stop: Tab reaches the newest message's, and ↑ ↓ Home
End move between them.
Repeat with long provider/agent attribution; text must wrap without overlapping
the copy control. Use `?chat=reading` to retain long-form Markdown/code/table checks,
`?chat=failure` for visible errors and `?chat=approval` for visible approval requests.
Truncated lifecycle events must retain explicit full-detail disclosure, rather than
being treated as ordinary one-line status updates.

Use `?chat=reading` at 1440 × 900 and 960 × 600. With the inspector initially closed,
open **Chats · no folder**, so the sidebar shows rows, and run the
computed-font/target/layout check, which holds the design spec's sizes from Sigil's
default preset: no text under 12px, 14px buttons and fields, 13px code, and 30px
controls except a row's expand and remove buttons, which the spec names inside the row:

```sh
playwright-cli -s=layout-check eval 'async () => (await import("/tests/browser/check-readability.ts")).checkReadability()'
```

Open the inspector and repeat with `checkReadability({ inspectorOpen: true })`.
At minimum width it must overlay, trap focus and close with Escape; at wide width
it docks beside the chat. Inspect long inspector values and buttons for wrapping,
code/tables for local scrolling, and the nested sidebar for reachable disclosures.
Expand the first conversation and its child and repeat the check at the default
sidebar width; each of the first three names must retain at least 120px of space.
Capture window `error` events in addition to console output when checking draft
growth and width changes, so observer-delivery errors are not missed.
