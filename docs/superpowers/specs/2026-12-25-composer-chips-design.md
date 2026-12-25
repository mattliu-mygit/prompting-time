# Every agent chat looks like Trubbish's

## Why

Matt wants every agent chat to look and work like Trubbish's. Prompting Time's own composer reads
badly and is partly broken. Its bottom row is native dropdowns: the provider ("Auto · Best fit"),
Thinking, and Context budget. Beside them sit a "?" that unfolds paragraphs of help, and Preview.
Under the box, a line reads "Auto → High · configured High". At some widths the provider dropdown
runs past the box and covers Send.

Wooper's Ask panel draws its conversations with Ditto's `AgentChat`, but it has no picker, no
context ring, and no level chip.

Golem, Rotom, and Trubbish already share one layout, built from Ditto's pieces:

- **A compact `AgentPicker` just before Send:** "Opus 5.5 High", whose menu chooses the AI, model,
  effort, and the context size it compacts at.
- **A `ContextRing`:** how full the context is, with the budget in its popover.
- **A `ComposerChip` on the left:** how freely the agent runs.
- **In the header:** `ChatHistory` and `NewChatButton`.

## Goals

- Prompting Time's conversation composer and Wooper's Ask panel use that same layout, from the same
  Ditto components.
- Send and Interrupt are always visible, at every width the window allows.
- Explanations sit where the user looks: an item's description in its menu, or a chip's tooltip.
  Nothing is folded behind a "?".

## Non-goals

- No change to what Prompting Time's router decides, to how thinking levels are chosen, or to what
  a context budget does.
- An ask on this Mac never runs at `full`, Matt's rule in Wooper's AGENTS.md. An ask about a review that ran on a provider runs there at `full`, as decided on 2026-12-18; the chip says so (below).
- The New conversation dialog stays as it is, apart from defaults (below).

## Approaches

1. **Prompting Time keeps native controls, restyled as chips.** It needs no Ditto change, but it
   doesn't match Trubbish, which is what Matt asked for.
2. **Everyone uses Ditto's `AgentPicker`, with an optional Auto entry. Chosen.** The Auto entry is
   added to Ditto for Prompting Time's router.

Matt chose 2 on 2026-12-25. He made Auto routing an addition that only a product turns on ("some
may not want it").

## Design

### 1. Ditto (in 0.19.0, not yet published)

- **The `auto` prop on `AgentPicker`:**
  - Its shape is `{ label: string; description?: string; chosen: boolean; onChoose(): void;
    detail?: string }`, for routing between AIs.
  - When given, the compact and row variants both list an "Auto" entry first, above the AIs.
  - While Auto is chosen:
    - the face shows `label`, such as "Auto · Best fit";
    - the tooltip shows `detail`, such as what Auto ran last turn;
    - the model and effort parts of the menu are hidden. The router picks those.
  - Without the prop, nothing changes: Golem, Rotom, Trubbish, and Wooper don't pass it.
- **Caller-supplied efforts:** `extraEfforts?: { value: string; label: string; description?: string }[]`
  are listed before the model's own efforts, such as Prompting Time's "Auto" (it picks per turn) and
  "Provider default". Choosing one calls `onChoose` with that value as the effort. *(Builder-check
  call: the `auto` prop can't place an entry among a chosen AI's efforts, so efforts get their own
  prop.)*
- **Richer AI entries:** each `ais` entry may carry `disabled?: boolean` and `description?: string`
  (a provider's diagnostic). *(Builder-check call.)*
- **Switching AI without a new chat:** `onSwitchAi?(ai)`. When given, choosing another AI calls it
  instead of `onNewChat`, and the menu says the switch applies to the next turn. Prompting Time
  passes it, since its conversations already move between providers turn by turn (`handoff.rs`)
  and the non-goals keep that. A switch while a turn runs keeps today's interrupt-confirmation
  dialog. *(Builder-check call.)*
- **The routing profile, which is optional:** a small "Routes by" group under Auto that switches
  between Best fit, Balanced, and Usage balance. Prompting Time passes these, each with a
  one-line description.
- Docs, the gallery (a picker with and without Auto), and tests. Release notes go in 0.19.0's
  entry.

### 2. Prompting Time's composer

**The picker:**
- The bottom row is Ditto's compact `AgentPicker` in `toolbarEnd`, with:
  - `auto` from the conversation's routing profile;
  - the AIs Prompting Time can run, with unavailable ones disabled and their diagnostic as the
    description;
  - choices per AI from eevee-chat's model lists. Prompting Time takes the `eevee-chat` crate at
    the pinned eevee rev for `choices`. That's the shared job Trubbish's `chat-choices` uses, and
    it replaces Prompting Time's partial list of efforts.
- **Model:** today a turn runs the CLI's configured model. Choosing a model in the picker passes
  it to the provider for the next turn. "Default" keeps today's behavior. This is one of two new
  capabilities in the runtime.
  - **Where a provider can't change a live session's model:** for example, Devin's `--model` sets
    only a new session's model, and Codex's is set when its thread opens. There, the choice applies
    from the next new session, and the picker's tooltip says so. *(Builder-check call.)*
  - **Saved per conversation:** the model is saved with the thinking and budget choices, a new
    column in `conversation_settings` by migration. *(Builder-check call.)*
- **Routing profile:** the other new capability. "Routes by" changes the conversation's stored
  `routingProfile` through a new `setRoutingProfile` request, end to end. *(Builder-check call.)*

**Thinking:**
- Prompting Time's Thinking preference maps onto the picker's effort:
  - a manual level is that effort;
  - **Provider default** is the picker's "Default".
- Prompting Time's **Auto thinking** (it picks the effort per turn) has no picker equivalent.
  - It and Provider default are Prompting Time's `extraEfforts`, so every thinking choice of
    today stays reachable, on Auto routing and on a chosen AI.

**Context budget:** the picker's `budgets` ("Compacts at"), with Prompting Time's sizes plus
"Default". `ContextRing` stays out until Prompting Time records context usage, which is not in
this work.

**Preview:** an icon `ComposerChip` in `toolbar`, labelled "Preview Markdown" or "Edit Markdown".

**Removed:**
- the "?" button and its help block;
- the footer decision line ("Auto → High · configured High").

Their facts move into the picker's tooltip, in words: "Last turn: Auto ran Claude Code at High
effort; your CLI is set to High."

**Kept as notices under the box:** the unsupported-level explanation and the retry note.

**Defaults:** a new conversation starts with the last choice the user made: Auto with its
profile, or a provider and model. That last choice is one app-wide preference, kept in the app window's local storage, not per
workspace. *(Builder-check call.)* Someone who never wants Auto picks a provider once. The New
conversation dialog's routing-profile select defaults to that last choice too.

### 3. Wooper's Ask panel

- **The picker:** `AgentPicker` (compact, no `auto`) in `composerToolbarEnd`, on plain Ask
  conversations only. Swarm, capture, and fix conversations keep the model their job started
  with, so they show the ring and the chip but no picker. *(Builder-check call.)*
  - `AskChat` in `protocol.ts` gains the chat's choice (AI, model, effort, budget) and level,
    from eevee-chat.
  - It chooses the AI, model, effort, and context budget for the open Ask conversation, from its
    next message.
  - It works as Trubbish's does: eevee-chat's `choices` and the chat's choice, through new Wooper
    actions shaped like Trubbish's `chat-choices` and `chat-choose`, such as `ask-choices` and
    `ask-choose`.
  - An AI change starts a new conversation, as `onNewChat` does in Trubbish.
- **`ContextRing`:** from the chat's `context`, which eevee-chat already reports, with the
  budgets in its popover.
- **A level chip on the left:** it shows the ask's mode as a chip whose tooltip says what that
  mode lets the agent do: "Auto", Devin's "Smart", or Codex's "Workspace" on this Mac. An ask on a
  provider shows "Full, in the review's sandbox", whose tooltip says the sandbox has no GitHub login
  and reaches only the work network. The chip offers no change.
- **Header:** the Ask panel already lists its conversations. It moves to `ChatHistory` and
  `NewChatButton` only if they fit the panel's tabs. That's the builder's call; say which.
- **Local reviews:** Ask works there too, from the selection bar and the panel. Matt decided this
  on 2026-12-25. Comment, Swarm, Capture, and drafts stay off. The selection bar never shows
  empty: with no button to offer, it doesn't appear.

### 4. Then

- Every product takes Ditto 0.19.0 in one pass.
- Prompting Time's `pageHost.ts` switches to Ditto's `allowedUrl`, as 0.19.0 planned.

## Constraints

- **Disabled states stay as today:** while submitting, while a child conversation runs, and while
  an interruption is pending.
- **Keyboard:**
  - the picker and chips open with Enter and arrows;
  - the message box keeps Enter to send and Shift+Enter for a newline.
- **Tests:**
  - Ditto: unit tests and the gallery for `auto`.
  - Prompting Time:
    - `Composer.test.tsx` for the picker and the mapping;
    - a browser check that, at the narrowest window and at 1024px, Send is visible, not covered,
      and nothing in the composer overflows its box;
    - Rust tests for passing a chosen model.
  - Wooper: page tests for the picker, ring, chip, local-review Ask, and the empty-bar fix;
    black-box tests for the new actions.
- **Public repos:** no personal paths or employer details.

## Left to the builder

- The exact wording of labels, descriptions, and tooltips.
- Icons.
- How the effort mapping in 2 is drawn, within the rule that no thinking choice is lost.
- The new Wooper actions' names.
- Whether the Ask panel's header uses `ChatHistory`.
