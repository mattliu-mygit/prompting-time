<h1 align="center">Prompting Time</h1>

<p align="center">
  <b>One Mac app for every coding agent you run.</b><br>
  Codex, Claude Code, and Devin conversations side by side, with routing, approvals, worktrees,<br>
  and an inbox of what needs you, plus plugins for the agents that work in the background.
</p>

<p align="center">
  <a href="https://github.com/mattliu-mygit/prompting-time/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/mattliu-mygit/prompting-time/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="macOS" src="https://img.shields.io/badge/macOS-Apple%20silicon-111?logo=apple&logoColor=white">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-111?logo=rust&logoColor=DEA584">
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-111?logo=tauri&logoColor=FFC131">
  <img alt="Solid 2" src="https://img.shields.io/badge/Solid%202-111?logo=solid&logoColor=7FA4D8">
  <img alt="SQLite" src="https://img.shields.io/badge/SQLite-111?logo=sqlite&logoColor=74C0E3">
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/prompting-time-chat-tools-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/prompting-time-chat-tools-light.png">
    <img src="docs/images/prompting-time-chat-tools-light.png" alt="Prompting Time's window: the All work sidebar with Needs you items from chats, Wooper, and Golem; a Codex conversation with its tool steps, one running and one failed; and the composer with routing, thinking, and context budget.">
  </picture>
</p>

Prompting Time runs the agent CLIs you already have signed in and keeps one shared record of
every conversation: who it went to and why, what each tool did, what waits for your approval, and
which checkout it works in. Each provider keeps its own login and sessions; Prompting Time never
copies credentials. It is a work in progress, built with Tauri, Rust, and Solid 2.

## What it does

- 🔀 **Routes each turn.** Auto picks a provider with a visible reason, or you pick one per turn.
  A conversation can switch providers between turns with a bounded context handoff, and
  `config.json` can send every turn to one AI.
- 🌳 **Nests conversations.** Any conversation can start children, and any child can orchestrate
  its own. The sidebar indents each generation, and a child opens with only its own activity.
- 🌿 **Keeps checkouts apart.** A chat in a Git project gets its own worktree by default, so
  concurrent agents never share files. An archived chat keeps its worktree for 30 days.
- 📥 **Shows what needs you.** Approvals, questions, and waiting chats sit in **Needs you** with
  plugins' items beside them. ⌘J steps through them, ⌘K searches work and runs commands.
- 🧰 **Shows the work, not the noise.** Each tool call is one row with its action and target;
  successful runs fold into a summary while failures and approval requests stay in view. Replies
  render Markdown, tables, and copyable code.
- 🎛️ **Steers and interrupts.** Steer a running turn where the provider supports it, interrupt it
  with Esc, and set thinking and context budget per turn.
- 🧩 **Hosts plugins.** Background agents such as [Wooper](https://github.com/mattliu-mygit/wooper)
  and [Golem](https://github.com/mattliu-mygit/Golem) install from a checked release archive and
  get a status row, a menu-bar clock, Needs you entries, a settings form, logs, and a sandboxed
  page. Paid or destructive plugin actions run only after you confirm the exact request.
- 💾 **Survives restarts.** Conversations live in SQLite with startup recovery; a turn that was
  running is interrupted rather than replayed.

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/prompting-time-chat-reading-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="docs/images/prompting-time-chat-reading-light.png">
        <img src="docs/images/prompting-time-chat-reading-light.png" alt="A formatted answer: headings, a list, a Rust code block with Copy code, and a table.">
      </picture>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/prompting-time-wooper-page-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="docs/images/prompting-time-wooper-page-light.png">
        <img src="docs/images/prompting-time-wooper-page-light.png" alt="Wooper's plugin page inside Prompting Time: a pull request's diff with Wooper's draft comment, with Wooper's list of reviews folded to a rail beside the sidebar's Needs you, and Golem and Wooper in the Plugins section.">
      </picture>
    </td>
  </tr>
  <tr>
    <td><b>Reading.</b> Markdown, tables, and code blocks in the conversation.</td>
    <td><b>Plugin pages.</b> Wooper's review page, opened from Needs you.</td>
  </tr>
  <tr>
    <td>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/prompting-time-plugin-settings-dark.png">
        <source media="(prefers-color-scheme: light)" srcset="docs/images/prompting-time-plugin-settings-light.png">
        <img src="docs/images/prompting-time-plugin-settings-light.png" alt="Wooper's Settings tab: a search over its settings and the form drawn from its settings schema, with Revert and Save.">
      </picture>
    </td>
    <td valign="top">
      <b>Plugin settings.</b> Where a plugin came from, its process, the programs it needs, and a
      form drawn from its settings schema.<br><br>
      The screenshots are the real frontend drawn by the browser layout fixture with invented data.
    </td>
  </tr>
</table>

## Quick start

You need Xcode Command Line Tools, Node.js 24 with pnpm, Rust through rustup, and at least one of
`codex`, `claude`, or `devin` installed and signed in
([Development prerequisites](#development-prerequisites) has the exact versions and each
provider's sign-in).

```sh
git clone https://github.com/mattliu-mygit/prompting-time.git && cd prompting-time
pnpm install --frozen-lockfile
pnpm tauri dev                       # or: pnpm tauri build --bundles app
```

`pnpm tauri build --bundles app` produces an unsigned
`target/release/bundle/macos/Prompting Time.app`; see [Develop and verify](#develop-and-verify).
The app keeps its state in `~/Library/Application Support/com.promptingtime.desktop/`.

## Status

Prompting Time is a work-in-progress local macOS desktop app for managing coding-agent conversations across installed CLI harnesses. It owns the shared conversation, routing, execution tree, approvals, and workspace state while each provider keeps ownership of its native authentication and sessions.

The current release candidate integrates Codex App Server, Claude Code, and Devin. Supported, authenticated CLIs are available for automatic routing or explicit provider selection. Claude's actual adapter has passed focused authenticated streaming/resume and approval smoke tests; application orchestration and native UI evidence are reported separately.

### What is implemented

- Multiple concurrent projectless and project-backed conversations.
- Nested conversations: any child may act as an orchestrator and create descendants.
- Deterministic automatic routing with a visible reason and per-turn provider override.
- Provider switching and bounded context handoff at turn boundaries, with hermetic coverage and a passed live Claude → Codex/Astra → Claude application smoke. See [version-specific evidence](docs/provider-protocols.md).
- Streamed timeline activity, approval and question handling, steering where supported, interruption, and safe archival.
- SQLite-backed conversation state with bounded queries, stable pagination, and startup recovery.
- A narrow Tauri macOS notification integration for background completion, failure, and needs-attention transitions, with hermetic policy and deduplication tests. Native delivery has not been exercised by an automated Tauri E2E or visual smoke test.

The interface is Solid 2.0 and TypeScript, built from the components in [Ditto](https://github.com/mattliu-mygit/solid-ditto) (`solid-ditto` on npm), and talks to a typed Tauri command boundary. Rust owns provider processes, routing, lifecycle supervision, SQLite persistence, and Git worktree safety. Each CLI's chats run on [eevee](https://github.com/mattliu-mygit/rust-eevee)'s sessions, which speak the CLI's protocol; Prompting Time's one bridge (`providers/eevee.rs`) normalizes what they report before it reaches the shared application model.

## Runtime compatibility

- The current development bundle is an Apple Silicon artifact. It requires macOS 14.5 or newer (`minimumSystemVersion`), whose WebKit is the first with CSS `light-dark()`, which solid-ditto's status and code colors use.
- Public CI builds on a macOS 15 runner. The locally inspected release artifact is Apple Silicon; Intel and universal bundles have not been locally built or tested.

## Development prerequisites

- Xcode Command Line Tools (`xcode-select --install`).
- Public CI pins Node.js 24.12.0 and pnpm 11.19.0. This checkout was also built locally with Node.js 26.5.0; current official Node.js macOS binaries target macOS 13.5 or newer ([Node.js supported platforms](https://github.com/nodejs/node/blob/main/BUILDING.md#platform-list)).
- Rust 1.98.1 through rustup; `rust-toolchain.toml` selects the required components.
- At least one supported local provider CLI.

Provider discovery, authentication checks, and launches preserve the order of absolute inherited
`PATH` entries, then append `$HOME/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, the standard
system binary directories, and Go's: `/usr/local/go/bin`, where Go's installer puts `go`, and
`$HOME/go/bin`, where `go install` puts programs such as gopls (Homebrew's `go` is in
`/opt/homebrew/bin`). Plugin commands get the same `PATH`. Duplicate, empty, and relative entries
are excluded; the home entries require an absolute home directory that can be represented in
`PATH`. This child-only environment also lets an explicitly located CLI find its shebang runtime,
such as Node.js. Custom installations already in `PATH` take precedence. Prompting Time does not
load shell startup files or modify the parent process environment.

### Codex

Install Codex, authenticate it with `codex login`, and confirm `codex login status` succeeds before starting Prompting Time. Prompting Time launches and owns `codex app-server`; it does not copy Codex credentials. The integration follows the official [Codex App Server documentation](https://learn.chatgpt.com/docs/app-server).

### Claude Code

Install Claude Code and run `claude auth login`; verify `claude auth status --json` before starting Prompting Time. Desktop registration runs eevee's login check (`eevee::once::signed_in`), which reads only the authentication boolean. Missing, unsupported, unauthenticated, or uninspectable installations remain visible with actionable diagnostics and are excluded from routing.

The compatibility gate accepts 2.1.314 or newer, the oldest Claude Code eevee runs; newer releases still undergo fail-closed protocol validation. Prompting Time starts one owned process per active turn and resumes its native session on subsequent turns. It supports streaming, in-app permission and single-select question responses, interruption, resume, and recursive child hierarchy; it does not support steering. The CLI selects its default model unless `config.json` names one (see Choosing the AI).

Claude runs with default permissions through stdio, empty filesystem settings sources, and an empty strict MCP configuration. Imported hooks, skills, memories, and other private resources are outside this milestone. The relevant official interfaces are documented under [headless mode](https://code.claude.com/docs/en/headless) and [user input](https://code.claude.com/docs/en/agent-sdk/user-input).

### Devin

Install Devin and run `devin auth login`; verify `devin models` before starting Prompting Time. Desktop registration runs eevee's login check, which checks Devin's version and that `devin models`, which asks Devin's servers, succeeds. Prompting Time runs `devin acp`, Devin's [Agent Client Protocol](https://agentclientprotocol.com) server: a short process creates each conversation's Devin session, which Devin keeps before its first prompt, and one owned process per turn loads that session and sends the prompt. It supports streaming, tool activity, in-app approval of Devin's permission requests (allow or reject once), interruption, and resume; it does not support steering, questions, or child conversations.

Devin loads your own Devin config, rules, and MCP servers, unlike Claude Code above. Its model name carries its effort, so only Auto and Provider default thinking are accepted, and neither changes the model. Devin compacts its own context: the conversation's context budget is not sent to it. Devin's thoughts, plans, usage, and its own protocol extensions don't reach the timeline.

### Choosing the AI

`config.json` in Prompting Time's Application Support folder (`~/Library/Application Support/com.promptingtime.desktop/`) picks the AI:

```json
{
  "ai": "devin",
  "agents": {
    "devin": { "model": "claude-opus-5-5-high-fast" },
    "claude": { "model": "sonnet" },
    "codex": { "model": "gpt-5.6-sol" }
  },
  "archivedWorktreeDays": 30
}
```

`ai` is `"codex"`, `"claude"`, `"devin"`, or `"auto"`. Set to a provider, automatic routing sends every turn to it while it is available, including turns in a conversation another provider started, which switch with the usual context handoff; the composer's picker still picks another for one turn. Left out or `"auto"`, routing keeps the current provider and balances usage as before. Each agent's `model` is passed to its CLI: `devin acp --model`, `claude --model`, and `codex app-server -c model=`; left out, the CLI's own default applies (`devin models` lists Devin's). A Devin model applies to conversations Devin starts after the change. `archivedWorktreeDays` is how many days an archived chat keeps its worktree (see [Workspaces](#workspaces)); left out, it is 30. Prompting Time reads the file when it starts, so quit and reopen it after an edit; a file it can't read stops conversations from starting and says what is wrong.

## Workspaces

A conversation can run without a project. For a Git project, Prompting Time defaults to a dedicated worktree so concurrent conversations do not share a checkout. You can explicitly choose the current checkout instead. A non-Git directory runs directly because Git worktree isolation is unavailable.

**New chat** asks where the agent should work: the folders of your recent chats (up to
five, most recent first), **Another folder…**, which opens the native macOS folder
picker, or **No folder**, for questions that don't need code. Prompting Time checks the
folder automatically, creates the chat, and puts the cursor in the composer. No title,
objective, typed path, or manual directory check is required. The folder name supplies
the initial title; your first message supplies the task.

New chats start from the last choice made in a composer: Auto with its routing
profile (**Auto · Best fit** until you choose another), or an AI and its model. The
collapsed **Advanced** options let you change routing or choose the current Git checkout before choosing a folder. Isolated
worktrees do not copy uncommitted checkout edits, and failed isolation never silently
falls back to the current checkout. Existing conversations keep their saved settings.

Archiving removes a conversation from active navigation but keeps its durable history. An
app-owned worktree stays for 30 days after archiving (`archivedWorktreeDays` in `config.json`), so
its files are still there if the chat is restored in that time. **Archived · N**, at the bottom
of All work, opens the archived chats with a click; **Restore** puts one back at the top of the
list with its history and opens it, and the sweep below leaves it alone from then on. A chat whose
worktree is already gone restores too: Prompting Time rebuilds the worktree at the same folder,
branch, and reference, checked out at the commit the chat started from, and the notice says so.
The chat's branch, when a removal whose branch delete failed or a folder deleted by hand left it,
is checked out at its tip instead, so commits the chat made on it come back, as long as it still
descends from that commit and no other worktree has it. If the rebuild cannot (the project folder
or that commit is gone, something else took the folder, or the branch now holds other history),
the chat opens read-only: the notice says why, and the composer says the worktree could not be
rebuilt, with **Try again**, which tries the rebuild again and says why if it still can't; a send
that still arrives tries it too. The Archived list says why the sweep kept a worktree, such as
"worktree kept: untracked files".
After 30 days archived, Prompting Time
removes the worktree, its `prompting-time/<conversation-id>` branch, and its
`refs/prompting-time/bases/<conversation-id>` reference, but only when the worktree has no
changes, untracked or ignored files, commits of its own, or running process, and no chat that is
not archived works in it. It never removes a worktree with changes; it keeps it and records why
in its database. It checks as it opens and every 6 hours, and checks a kept worktree again each
time. The inspector's Cleanup line says whether a worktree is app-owned, clean, nondivergent, unused, and still bound to its recorded Git metadata, or names the blocker.

## Conversation continuity

The default layout gives the conversation room to breathe: the inspector starts
closed and opens on demand. Sizes follow Sigil's default preset at standard display
scaling: chat and draft text use its 16px large size, controls and sidebar labels
14px, code 13px, and secondary text 12px, its smallest; controls are at least 30px
high. Text is Katagami Text and code Katagami Mono. The new-window default is
1440 × 900; smaller windows remain
supported, with the inspector opening as an overlay when it would crowd the chat.

A single compact header holds the conversation title, provider, current status,
and the inspector's toggle. **More → Archive conversation** keeps archival out of the main
reading area. While Settings (⌘,) shows, the header's **Close**, or Escape, goes back to the chat or
plugin it opened over. The sidebar, **All work**, starts with **«** (**Fold All work**), **Search** (it searches work and chats), **New chat**, and the
status filter; then, while a chat's message waits for its turn, "1 message queued", which opens that chat; then **Needs you**, shown only while something needs you, or a quiet "Nothing needs you" in its place; then the chats;
and at its bottom a small **Plugins** section with **Add plugin…**. **«** folds the sidebar to a narrow
rail, "» All work" in words turned 90 degrees, and a click on the rail unfolds it; a fold you
choose stays while you move between chats. New chat moves into
the header while the sidebar is folded, and the palette's **Search**
stays in the header. The list's sections work like VS Code's sidebar panes: every
section's heading, with its count, stays on screen, the folded sections stack at the
bottom, and the open ones share the space above them, each scrolling on its own. Drag the sidebar's right edge, or focus it and use
the arrow keys, to make it 220 to 520 pixels wide; the width, like which of its sections are
open, is remembered on this device.

On macOS, **⌘+** (or **⌘=**) zooms the whole app in, **⌘−** zooms out, and
**⌘0** resets to 100%. Zoom ranges from 75% to 200% in 25-point steps and is
remembered on this device across launches. These shortcuts also work while typing.

The window is light or dark as macOS is, until you choose otherwise in **Appearance**, at the
top of Settings (⌘,) or in the menu bar's **View › Appearance**: System, Light, or Dark,
remembered on this device. Plugin pages switch with it. **⇧⌘L**, also in the ⌘K palette, switches between light and
dark, and the palette can go back to System.

The center pane prioritizes the conversation: assistant replies and your messages
render Markdown, tables, and copyable code blocks. Newly captured tools show an
actual action and target in one compact row that updates as the operation finishes.
Consecutive successful work collapses into a summary of the loaded operations;
running tools, failures, unknown outcomes, and requests for approval stay visible. **Show details**
reveals captured input, output, error, and context, with explicit empty, missing,
or truncated output. Older status-only records remain readable but cannot recover
details that were never captured. Routine protocol notifications live under **Diagnostics** in
the right inspector and load only when you open that section or request another page
or refresh. They remain in durable history without crowding out chat messages.

Messages use a compact layout with a copy icon beside the sender, smaller bubble
padding, and tighter gaps. Copy stays visible and keyboard accessible. Routine
run updates share one muted line, wrapping when needed; failures, notices, and
truncated details remain visible. Message text and paragraph readability are unchanged.

Scrolling up pauses following streamed output. **Jump to latest** returns to the
current reply. Long responses and event details remain bounded, with explicit
disclosure for truncated content; copy controls distinguish previews from complete
messages. Markdown never runs code or automatically loads remote images. Ordinary
HTTP(S) links open in the default browser; other external URL schemes are inert.

The composer edits Markdown source with an optional preview. **Enter** submits;
**Shift+Enter** inserts a newline. The input grows with the draft, then scrolls within
its height limit. Successful submission clears the draft and restores input focus;
failure keeps the draft available. Submitted text preserves Markdown whitespace.
The row under the input is laid out as in the plugins' chats. On the left, a chip says how
the AI runs, which it only reports: **Asks first** for Claude and Devin, whose calls their
own settings don't allow wait for your approval in the timeline, and **Workspace sandbox**
for Codex, which writes only in the chat's folder and asks before going past it; while
Auto routes, it is the AI that ran last turn, else the one Auto would run. Then a Preview chip. By Send,
a ring fills as the context nears the size it compacts at; it is empty until a turn has
reported the context. Its popover breaks the count down and sets **Compacts at**,
200k–500k (300k by default) or **Default**. Then a picker, whose face names the model and effort, or while Auto is
chosen what Auto ran last turn ("Auto · Claude Opus 5.5 High"; "Auto · Best fit" before
any turn). It chooses **Auto** with how it routes (**Routes by**: **Best fit**, which keeps the
chat's AI and else picks the least used, or **Usage balance**, the least used AI each turn; a
chat an older build set to Balanced, which routed as Best fit does, reads as Best fit), or an AI
and its model, from the lists the CLIs give
(**Default** leaves the model your CLI is set to), and
the **Effort**, where **Auto** picks one per turn and **Provider default** leaves
your CLI's setting.
Each choice applies from the next turn; on this Mac, Codex keeps the
model its app-server started with, so a Codex model applies on the cloud instance.
Native model limits and response headroom may cause earlier compaction. Your
visible history stays intact. See the [native compaction contract](docs/superpowers/specs/2026-09-17-context-compaction-design.md)
for supported CLI versions and compatibility limits. The picker's tooltip says what
ran last turn ("Last turn: Auto ran Claude at High effort; your CLI is set
to High."), with Auto or an AI chosen, and for Codex chosen on this Mac that a model
applies only on the cloud instance; errors and reasons that sending is blocked show under the input.

Unsent drafts, provider choices, and Markdown preview stay with each conversation
when you switch away and back. They are kept in memory only and are discarded when
the app closes; no draft autosave files are created. Only the last choice made in a
picker is kept, in the window's storage on this device, for new chats. A completed send clears only
the submitted draft, not newer edits or another conversation's text.

Returning to a recently visited conversation restores your reading position and
expanded activity, including loaded older history. A view following latest keeps
following new output. Reading context stays in memory for up to ten recent views;
it is not saved across app restarts.

Press **⌘K** or use **Search** to find active conversations by title
or project and run common commands. The same palette can create a conversation,
fold or unfold All work, toggle the inspector, or focus the message input. Arrow keys select, Enter opens
or runs the selection, and Escape returns to where you were. Search covers
conversation names/projects and loaded child conversations, not message contents.
Composition input and held Enter keys do not accidentally submit messages.

Roots and children use one conversation model and the same chat view. The sidebar
indents each generation; expand a child to see its own children. Completed children
remain available after the parent starts another turn. Search includes loaded
children, and an ancestor path lets you return to a parent.

Selecting a child opens only its captured activity, not its parent's transcript.
Provider-observed children may have incomplete message history and are read-only
except for supported approval responses. The app explains that limitation and
never sends a child-view message to the parent. Parent drafts and reading positions
survive visiting children. Children inherit workspace context without creating
another worktree or gaining cleanup ownership.

Child identity is currently scoped to the recorded parent run: repeated observations
reuse one child conversation, but the same native child seen in a later parent run
is a separate conversation. The app does not guess cross-run continuity or import
missing historical transcripts.

**Send**, **Steer**, and **Interrupt** stay tied to the provider's supported state.
The composer does not silently queue a message when steering is unavailable.

Confirmed steering is saved as user input in the shared timeline and message history before a
turn becomes terminal. Dropping the UI request does not abandon an admitted operation. Rejected
or uncertain steering is not presented as accepted and is never automatically replayed.

Acknowledged question answers contribute bounded question-and-answer context, associated with
the requesting provider and agent. Secret questions and answers are excluded from this shared
projection before formatting or truncation; the exact response remains in the private approval
record. Child-answer context is available to another provider, but this does not prove that the
original native root directly saw its child's answer.

Handoffs select bounded recent history. Confirmed input is not guaranteed to remain in every
future prompt after arbitrarily much newer content. These fixes apply to new input; they do not
backfill previously lost steering or historical answers. A crash without durable confirmation
leaves the outcome unconfirmed, with no replay.

## Plugins

Prompting Time can host background agents, such as Wooper, as plugins. The Rust core installs,
checks, starts, and stops them, and the window shows them.

- **Screens.** Installed plugins sit in the Plugins section at the bottom of the sidebar, one
  quiet row each: the name, which opens the plugin's page at its home route, `/`; its status in
  words and a dot, from its process and the `agent` of its status format 2, such as "Running ·
  next poll 3:45 PM" or, in red, "Missing gh"; and a ⋯ menu, opened by a click, with Poll now
  (`round`), Pause or Resume (`pause`, `resume`; Resume while the status says `paused`), Stop or
  Start, Settings, and Logs. While a plugin shows, the All work sidebar folds to a narrow rail, "»
  All work · N waiting on you" in words turned 90 degrees (without the count when no chat waits);
  a click on the rail unfolds it and leaves the plugin in place until a chat is chosen, and **«**
  at the sidebar's top folds it again. The
  window's header then shows the plugin's name, its status words, and a ⋯ menu with the same
  controls; Settings and Logs open in the main view as the tabs Logs (the end of its log, with
  search and copy) and Settings (where it came from, who runs it, the programs it needs, and its
  settings in a form drawn from its settings schema, which the plugin checks and saves; the form
  itself refuses a number outside the schema's `minimum`, `exclusiveMinimum`, `maximum`, or
  `exclusiveMaximum`, saying beside it what it must be, such as "Must be above 0.", and keeps Save
  off until it is in range), and
  Open page in that menu goes back to the page. Everything else the plugin shows, such as its
  history, is on its page. Stop asks first and names the items whose dot says they run now.
  **Add plugin…**, always at the end of the Plugins section, and the palette install a plugin:
  from a release URL or a release archive on this Mac, checked by its SHA-256, or by running a
  plugin folder in place, for development. In the cloud, a release URL is downloaded by the cloud
  instance, and **Upload an archive…** sends a release archive on this Mac there in parts, each
  checked by its SHA-256, showing the parts sent; the cloud installs it once it's whole, with the
  same checks, up to the 256 MiB a release download may be. An upload cut off sends only the parts
  the cloud lacks when tried again. A plugin folder can't run in place there.
- **Menu bar.** While there is a chat or a plugin to list, Prompting Time puts a clock in the
  macOS menu bar, a template image that macOS draws in the menu bar's own color, with a dot at its
  top right while a chat waits on you, or a plugin's row is red, its status lists a blocker, or it
  can't start. Its menu starts with the chats, from both instances while the cloud is connected,
  each with its title, "(cloud)" for a cloud task, or "(cloud, offline)" for one the sidebar grays
  because the cloud doesn't answer, and its row's status words, such as "Auth refactor · working";
  choosing one opens it. Needs you lists the chats waiting on you that the
  sidebar's Needs you shows, then how many items need you, which opens the first; Running, the chats that
  work, wait for their turn, or prepare their repo; Recent, the five most recent others. Each
  section lists eight chats at most and counts the rest, and a long title is cut short. Then it
  repeats the Plugins section's rows, from the same status in the same words: each plugin's name,
  which opens its page; its status words; its Pause or Resume (Start while it is stopped) and Poll
  now; then Open Prompting Time and Quit Prompting Time. It is on by default; the palette's "Hide
  Prompting Time from the menu bar" turns it off and "Show Prompting Time in the menu bar" back on,
  and this device remembers the choice.

- **Install.** A plugin is a release archive holding one folder with `prompting-time-plugin.json`,
  in the format of [`docs/prompting-time-plugin.schema.json`](docs/prompting-time-plugin.schema.json),
  and the commands it names; [`docs/plugin-contract.md`](docs/plugin-contract.md) says what
  Prompting Time expects of those commands. The skill
  [`skills/build-prompting-time-plugin`](skills/build-prompting-time-plugin/SKILL.md) walks an
  agent through writing one; link its folder into `~/.agents/skills` or `~/.claude/skills`.
  Prompting Time downloads it over HTTPS with the `curl` on its `PATH` and
  refuses it unless its SHA-256 matches the one given. For development, a local archive (with
  the same check) or a local folder, which runs in place, works too. Installed copies live in
  `<Application Support>/plugins/<name>/`, beside a record of where each came from. Installing
  over a plugin waits until the actions running from its old files end, so an action that runs for
  minutes holds the install up that long. Meanwhile the plugin's new actions, including the status
  read behind its row and Needs you entries, wait for the install.
- **Prerequisites.** Before starting a plugin, Prompting Time looks for each program its manifest
  lists on the PATH plugin commands get, the same one provider CLIs get. A program needed only
  for some settings is checked against what the plugin's `get-settings` action prints.
- **Start and stop.** When Prompting Time opens or installs a plugin, it starts the manifest's
  start command in its own process group, unless a live copy of that command holds
  `<state folder>/run.lock/pid`, such as one started from a terminal. When Prompting Time quits,
  it sends SIGTERM to the process groups it started and kills them after 5 seconds; a copy it
  did not start keeps running. Stop and Start do the same on request: Stop ends only the copy
  Prompting Time started, and Start honors the run lock; the plugin runs again the next time
  Prompting Time opens. The start command's output goes to `<Application Support>/plugins/<name>.log`,
  which each start empties; the Logs tab shows its last 256 KiB. Plugins start even when
  conversations cannot, such as when the conversation database does not open.
- **Actions.** Prompting Time runs a plugin's actions and returns their output and exit code. It
  keeps the first 8 MiB of what an action prints on stdout and the last MiB of its stderr, and
  says when stdout was longer; a status larger than that fails to read with an error saying so.
  An action marked `confirm` first runs with `--print`, which changes nothing outside this Mac, saves
  the request it would run in a file in the plugin's state folder, names that file in its output,
  and prints `fingerprint: <hex>`, the file's SHA-256, last. Prompting Time returns that file's
  text for the confirmation, and runs the action for real only with the fingerprint the user
  confirmed, as `--expect <hex>`. The confirmation closes as the user confirms, and that run goes
  on in the background; a second confirmation of the same request, the same action with the same
  arguments, is refused until it ends, while the same action with other arguments, such as a
  submit of another review, runs beside it. While
  it runs, a notice shows the step it last reported, such as "Committing fix 2 of 4…": every action
  gets `PROMPTING_TIME_PROGRESS`, a file to write that step to, which Prompting Time reads when it
  changes (and every 250 ms besides) and removes when the action ends; a bulk confirmation shows
  the running item's step the same way. Exit 13 means the request changed, so the confirmation
  opens again on the new one and asks again; any other failure shows a notice naming the plugin,
  the action, and the last line it printed on stderr. A refusal at `--print` shows the exit code
  and stderr in the confirmation. Settings are saved through the `save-settings` action, which
  checks them.
- **State.** A plugin keeps its state in `$XDG_STATE_HOME/<name>` (default
  `~/.local/state/<name>`). Prompting Time passes its `XDG_STATE_HOME` to plugin commands, watches
  that folder, and sends the window a `pluginChanged` event naming the files that changed.

- **Pages.** A plugin's page is the folder that holds its manifest's `page.entry`, which must be a
  folder inside the plugin's folder, such as `page/dist/` for `page/dist/index.html`, so the page
  never reads the plugin's commands or manifest. The window loads
  it from `pt-plugin://<name>/<path>` in an iframe sandboxed to scripts only, so the page has the
  origin "null" and reaches neither the window nor Tauri. Its HTML files load only with
  `?pt=<token>`, a token Prompting Time makes for each plugin when it runs and puts only in the
  address it gives the plugin's frame, so a page can reload itself but cannot navigate its frame to
  another plugin's page, which the window would take for its own. SVG files, which a frame can also
  open as a document, are served under a policy that runs no script. Prompting Time serves only files inside
  that folder (403 for `..` or a symlink out of it), of at most 64 MiB each, each with `Access-Control-Allow-Origin: null`,
  for the page's module scripts and fonts, and a Content Security Policy that allows the page's own
  files, inline styles, data URLs, compiling WebAssembly, and workers from `blob:` URLs the page
  makes, and no fetches. A file whose name carries Vite's content hash, such as
  `assets/index-B7NvPNne.js`, is kept for as long as the window runs, and every other file, the HTML
  entry included, is read again at each load, so an update shows at the next load. The window keeps
  the 3 pages the user opened last loaded, hiding the ones not shown (`PluginPages`); a page closes
  when its plugin is updated or installed again. The window has its own policy, in
  `tauri.conf.json`, which frames only `pt-plugin:`; the Vite server sends it too, so development
  and the browser fixture run under it.
- **Page messages.** The page talks to Prompting Time only through postMessage, in page protocol 2,
  the only one Prompting Time speaks; a manifest must say `page.protocol: 2`. The page sends
  `ready`, then `call {id, action, args}` to run one of its manifest's actions with `args` after
  the action's command, and gets back `result {reply_to, json}`, all the action printed (parsed
  when it is JSON, else the text), or `error {reply_to, message, stage?, exit_code?, stderr?,
  truncated?}`. An action that succeeds but prints more than 8 MiB gets an `error` with
  `truncated: true` and no part of its output, so a page never parses cut-off JSON; a page that
  needs more reads it in parts.
  `message` is for display. `stage` says how far a call got: `cancelled` when the user cancelled
  the confirmation, `preview` when a confirm action's `--print` refused (the confirmation shows the
  refusal, and the page hears once the user closes it), or `run` when the action failed when run
  for real; it is absent when Prompting Time refused the call before then. When the plugin's
  command refused, `exit_code` (null on a signal) and `stderr` (untrimmed, at most its last MiB)
  say how. Prompting Time drops any message that does not fit, refuses an action the manifest does
  not declare, runs an action marked `confirm` only through the confirmation, and refuses
  `--print` and `--expect` (or `--print=…`, `--expect=…`) among a confirm action's arguments,
  whoever passes them: a page, or an item ID a row action passes. Unasked, the page gets `open {route}` for the item or blocker the user opened,
  `changed {files}` when files in the plugin's state folder change, null when more changed than
  one event lists (a hidden page gets those that came while it hid as one, when it shows), and `theme {mode}`, `"light"` or `"dark"`, once it is ready and whenever the
  window switches, which a page passes to `solid-ditto`'s `applyTheme`. A page ignores a
  type it does not know. A call holds at most 64 arguments of at most 64 KiB together; a call past
  either limit gets an `error` at once that names the limit, and nothing runs. A page runs at most 16
  calls at once, and up to 64 more wait their turn and run oldest first; a call past those gets an
  `error` naming both limits. Queued calls never run once the page goes away or loads again,
  and a page that loads again hears no answer to what its last load asked.
  The page may also send `open_url {id, url}` to open a link in the user's browser. Prompting Time
  opens it only when it is https and its origin (scheme, host, and port) is exactly one of the
  manifest's `page.open_urls`, such as `"open_urls": ["https://github.com"]`, and answers
  `result {reply_to, json: null}`; anything else, including any URL from a manifest that lists no
  origins, gets an `error {reply_to, message}` and opens nothing.
  It may send `open_file {id, path}` to open an image or PDF in the Mac's default app for it, such
  as Preview. Prompting Time resolves `path`, which must be absolute, with every symlink followed,
  and opens it only when it is a regular file inside one of the manifest's `page.open_files`,
  folders of the plugin's state folder such as `"open_files": ["runs"]`, and ends in an image or
  PDF extension (not SVG); it answers as for `open_url`.
  It may send `start {id}` to start its own plugin's start command as Start does, unless it runs;
  the message names no plugin or command. Prompting Time answers `result {reply_to, json: null}`
  once it runs, here or elsewhere, or an `error {reply_to, message}` with why it did not start,
  such as a missing program.
- **Status format 2.** A plugin whose manifest has a `status` key, `{"format": 2, "groups": [{"id",
  "title", "needs_you", "order"}], "item_actions": [...]}`, prints the format in
  [`docs/plugin-status-v2.schema.json`](docs/plugin-status-v2.schema.json) from its `status` action:
  its row's words and dot (`agent`), problems that stop every job (`blockers`), at most 50
  `items`, each in one of the declared groups, and optionally `paused`. Other top-level fields,
  such as what the plugin's page reads, are ignored. Group IDs are unique and lowercase-kebab,
  and `item_actions` name declared actions. The sidebar's Needs you is one list: the blockers
  ("blocks every job"), then the items of each group marked `needs_you`, by the groups' `order`
  and each group's items newest first, each showing its title, its group's title beside its dot,
  and the plugin's name, then the chats waiting on you. Items in the other groups stay out of the
  sidebar; they are the plugin's page's to show, and the palette's Work group still finds them.
  Command-J steps through Needs you, and the menu bar counts the plugins' items in it. "Search
  work and chats" finds blockers by title and Needs you items by title, detail, or project
  folder; Escape clears it and Enter opens the first result. A row's ⋯ menu, opened by a
  click, lists the item's `actions` and runs the chosen one as `<command> --item <id>`, through
  the confirmation for an action marked `confirm`; a blocker's `action` runs with no extra
  arguments.
  Every Needs you row's ⋯ menu, a waiting chat's too, ends with Hide, which takes the entry out of
  Needs you until it changes: an item until its `updated_at` does, a blocker until its title or
  dot does, and a chat until it stops waiting or it or one of its children asks something new,
  such as another approval. A notice says "Hidden <title>" with Undo, and
  "Hidden · N", folded at the end of Needs you, opens on a click to the hidden entries, each
  with Show again. Chips above Needs you, shown while it holds more than one kind of entry,
  choose what it lists: All, Chats, or one plugin's, each with its count. Command-J and search
  keep to the chosen chip; Command-J, the menu bar's count, and opening the next item skip what
  is hidden. A chat that is hidden or filtered out shows with its folder's chats. This device
  remembers what it hides and the chosen chip. Each Needs you row has a checkbox in its icon's
  place, shown on the open or focused row and on every row while any is checked, never on
  pointing: a click checks it, Shift+click checks the rows between it and the last one clicked, x
  checks the focused row, Command-A on a row checks all the chip lists, and Escape unchecks them.
  While any is checked, a bar at the bottom of the sidebar says how many and offers Hide ("Hid N"
  with Undo) and the row actions every checked entry lists, when all are items of one plugin. Such
  an action runs once per item with `--item <id>`, one after another. One marked `confirm` asks
  once for all of them: Prompting Time previews each item in turn with `--print`, shows one
  confirmation listing each item's title and what it will send, or "won't run" with the plugin's
  words when its preview refused, and on Confirm runs each ready item with its own `--expect`;
  Cancel runs nothing. Items whose run exits 13 are previewed again and shown for one more
  confirmation. A notice then says what happened, such as "Rerun ran on 2, failed on 1". A checked entry that leaves what Needs you lists
  is unchecked. An item or blocker that does not fit is left out, as are row actions the manifest
  does not allow. A click on an item or blocker, Command-J landing on one, or choosing one in the
  palette opens the plugin's page at its `route`, with the sidebar folded to its rail, keeping
  the page loaded from one row to the next. When the item or blocker the page shows leaves Needs you, because the plugin's status
  moves it to another group or drops it, as after the user acts on it in the page, or the user hides it, Prompting Time
  opens the next thing under Needs you in Command-J's order, or stays when nothing is left; an
  item opened from another group stays, as does any while its plugin's status can't be read.
  Wooper's page draws a review's diff and header and a failed review itself.

## Example config

Scrubbed examples of the files a person writes, each read by the tests with the code that reads
the real file; [`examples/README.md`](examples/README.md) explains the JSON files' keys.

- [`examples/config.example.json`](examples/config.example.json): `config.json`, the AI, models,
  archived worktrees, and the cloud instance.
- [`examples/plugin/`](examples/plugin/): a plugin's manifest and settings schema, for plugin
  authors.
- [`examples/cloud-server.env.example`](examples/cloud-server.env.example): the variables
  `prompting-time-server` reads, by name and meaning.
- [`deploy/sandbox.args`](deploy/sandbox.args) and
  [`deploy/sandbox.private.args.example`](deploy/sandbox.private.args.example): the cloud
  sandbox's options and your own egress hosts.

## Develop and verify

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

Vite binds `http://localhost:1420` and fails if the port is occupied, matching Tauri's
development URL. The optional [browser layout regression](tests/browser/README.md) renders the
real frontend with synthetic data to check pane scrolling and composer visibility. It does not
connect to native providers or establish native WebView acceptance.

The theme and the Solid 2.0 components come from [Ditto](https://github.com/mattliu-mygit/solid-ditto)
(`solid-ditto` on npm), which plugin pages use too. Its repository holds the component gallery and
releases.

Run the release checks with:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --no-fail-fast
pnpm lint
pnpm test
pnpm exec tsc --project tests/browser/tsconfig.json
pnpm build
pnpm check:browser
bash scripts/privacy-scan.test.sh
bash scripts/privacy-scan.sh
pnpm tauri build --bundles app
```

The unsigned bundle is produced at `target/release/bundle/macos/Prompting Time.app`. Open it directly from Finder for local testing, or copy it into `/Applications`. Because the development bundle is not Developer ID-signed or notarized, macOS may require you to use Finder's **Open** confirmation. Do not distribute it as a trusted release artifact.

## Opt-in live probes

Public CI uses hermetic fixtures and does not consume provider accounts. Live probes create only temporary test workspaces and must be enabled explicitly:

```sh
PROMPTING_TIME_LIVE_DEVIN=1 PROMPTING_TIME_LIVE_DEVIN_MODEL=claude-opus-5-5-high-fast \
  cargo test -p prompting-time-core --test adapter_contract live_devin -- --ignored --nocapture
```

No live provider result is implied by a normal test or build. Claude's and Codex's live probes went with Prompting Time's own adapters when eevee took over the chats; eevee's own live checks cover those CLIs. See [provider protocol evidence](docs/provider-protocols.md) for what the adapters were built on.

## Privacy boundary

Runtime state lives under the user's macOS Application Support directory. Conversations, prompts, model output, tool output, machine paths, credentials, provider sessions, imported resources, and local configuration do not belong in this repository.

Background notifications use only the fixed app name and a fixed status label. Conversation titles and content never appear in notification payloads.

`scripts/privacy-scan.sh` examines tracked files only. In addition to its generic path, credential, provider-state, and runtime-artifact checks, a maintainer can supply a newline-delimited literal denylist stored outside the repository:

```sh
PROMPTING_TIME_PRIVATE_TERMS_FILE=/absolute/path/outside/repository.txt \
  bash scripts/privacy-scan.sh
```

The scanner reports categories only; it does not print matching content or private denylist terms. This is a release gate, not a substitute for reviewing the staged diff.

## Recovery behavior

Before any session or turn call, the supervisor atomically claims the queued run in SQLite and marks its dispatch outcome as potentially ambiguous. New-message persistence and its first claim commit in one transaction. Every provider start, resume, turn, steering, or approval-response call also checks the current durable owner immediately before dispatch. After a run is claimed, every supervised event, native-session bind, context advance, approval transition, fallback, interruption, failure, and terminal transition checks that same expected owner inside its write transaction; a superseded supervisor fails closed. Claims use a 120-second lease renewed every 15 seconds for both executing and capacity-queued work. Recovery adds a five-minute stale margin, so a scheduler stall or ordinary macOS sleep does not let another instance interrupt a live owner merely because one renewal was delayed.

A competing instance leaves claimed work alone during startup, including a wall-clock-expired claim, so a process waking from macOS sleep gets a full live scheduling window to renew. Each reconciler must first win a unique durable recovery-attempt claim before reserving supervisor capacity, enqueueing, or interrupting; CAS losers do nothing. A safely re-entered queued root promotes that temporary claim to the stable supervisor owner with another CAS immediately before enqueue. After two minutes, and every two minutes thereafter, bounded background recovery atomically takes ownership only after the lease and stale margin have elapsed and only when the prior owner is a different instance. This fences a late former owner before the run is interrupted child-first with an actionable diagnostic. A provably unclaimed queued root can be re-entered after restart. An ambiguous claim is never replayed, and running or waiting turns are never replayed because the current model does not retain a provider-confirmed active-turn token.

Shutdown asks owned run tasks and provider adapters to stop, waits up to five seconds, then forces and awaits remaining owned work. Startup reconciliation has a fixed deadline and fails closed if it cannot establish coherent durable state.

Provider transports and Git commands start in owned subprocess groups. Bounded cleanup signals
the group before reaping its leader, including after a natural leader exit, so inheriting workers
and Git hooks cannot simply outlive their direct parent. This contains signalable descendants
that remain in the group; it does not contain processes that deliberately create another group,
session, or credential boundary. Drop cleanup is a last-resort signal/reap path and cannot report
errors to its former caller.

## Known limitations

- Claude multi-select questions are safely declined; the current UI supports single-select responses.
- Codex child lifecycle and controls are supported, but child transcripts are not imported into root history. A root ending with active descendants fails conservatively and cleans up; it does not leave an unbounded background run.
- Claude task identities drive recursive hierarchy and status, but do not imply direct child-session resume. Grandchild text forwarding was not observed in the depth-two live protocol probe.
- If Claude is cancelled before its first prompt and the app then restarts, initialization alone may have left no resumable native transcript. The next attempt fails closed and may require a new conversation. Completed and interrupted prompt sessions have resumed successfully in focused live probes.
- The app is not Developer ID-signed or notarized.
- There is no updater or packaged installer yet.
- Active or approval-waiting provider turns are conservatively interrupted on app restart.
- Native notification delivery and full Tauri visual/E2E flows have not been smoke-tested; current evidence is hermetic Rust/UI coverage and bundle inspection.
- Notification deduplication keeps one small process-local entry per active conversation and prunes entries during complete paged resynchronization.
- Archived conversations do not yet have a dedicated history browser.
- Worktree cleanup blockers are reported but there is no force-delete path.

## Milestone 2

The next milestone is a private, provider-neutral local resource library for skills, memories, and referenced files. It will preserve source metadata, deduplicate content, record provider compatibility, and stage selected resources into provider-native formats. None of those private resources will be committed to this public repository, and Milestone 1 does not copy them.

The durable product and architecture contract is in the [Prompting Time design specification](docs/superpowers/specs/2026-09-03-prompting-time-design.md).
