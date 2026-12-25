# Composer controls as Ditto chips

## Why

The conversation composer is hard to read and partly broken. Its bottom row holds native
dropdowns: the provider ("Auto · Best fit"), Thinking, and Context budget. Beside them sit a "?"
that unfolds paragraphs of help, and a Preview button. Under the box, a line reads
"Auto → High · configured High". At some widths the provider dropdown stretches past the box and
covers Send. The plugin chats (Golem, Trubbish, Rotom) build the same row from Ditto's pieces and
read clearly. Matt asked for Prompting Time to match them.

## Goals

- Send and Interrupt are always visible, at every width the window allows.
- One quiet row of chips, laid out as the plugin chats are: how the turn runs on the left, and
  what runs it at the right, just before Send.
- Every explanation is in plain words where the user looks for it: an item's description in its
  menu, or a chip's tooltip. Nothing is folded behind a "?".

## Non-goals

- No change to what routing, thinking, or the context budget do, to the store, or to the bridge.
- No Ditto change: this uses Ditto 0.18.1's `Composer` `toolbar`/`toolbarEnd` and `ComposerChip`.
- The New conversation dialog is unchanged.

## Approaches

1. **Use Ditto's pieces as they are (chosen):** `ComposerChip`s with menus for the provider,
   Thinking, and the context budget; an icon chip for Preview. No release needed, and it matches
   the plugin chats.
2. **Extend Ditto's `AgentPicker` to know Prompting Time's routing.** That gives one picker
   everywhere, but needs a Ditto release, and Auto routing across providers doesn't fit the
   picker's one-AI-and-its-models menu.

Matt picked 1 on 2026-12-25.

## Design

- **Provider chip** in `toolbarEnd`, before Send, where the plugins' compact picker sits:
  - shows "Auto · Best fit" or the provider's name, such as "Claude Code";
  - its menu lists Auto (with the routing profile) and each provider;
  - an unavailable provider is disabled, with its diagnostic as its description;
  - shown only when the conversation can route, as today.
- **Thinking chip** in `toolbar`:
  - shows "Thinking: Auto", or the level;
  - its menu lists Auto, Provider default, each level the model reports, and a "(saved)" level
    the model doesn't report;
  - each item carries one line saying what it does;
  - the tooltip replaces the footer line, in words: "Last turn: Auto chose High; your CLI is set to
    High." plus the decision's reason;
  - while a turn runs, the tooltip says the choice applies to the next turn.
- **Context chip** in `toolbar`:
  - shows "Context: 300k" or "Context: default";
  - its menu lists the budgets and Provider default, with one line on what a budget does.
  - Ditto's `ContextRing` isn't used, since Prompting Time reports no context usage to fill it.
- **Preview** as an icon chip in `toolbar`, labelled "Preview Markdown" or "Edit Markdown".
- **Removed:** the "?" button, its help block, and the footer decision line. Their sentences move
  into the item descriptions and tooltips above.
- **Kept as notices under the box:** the "not reported as supported" explanation, and the retry
  note.

## Constraints

- Disabled states stay as today: while submitting, while a child conversation runs, and while an
  interruption is pending.
- Keyboard: the chips are buttons whose menus open with Enter and arrows (Ditto's `ComposerChip`).
  The message box keeps Enter to send and Shift+Enter for a newline.
- Tests: update `Composer.test.tsx` for the chips. Add a browser check that, at the narrowest
  window and at 1024px, Send is visible, not covered, and nothing in the composer overflows its
  box.

## Left to the builder

- The exact words of each description and tooltip.
- The chips' icons, if any.
- Whether a chip's text shortens at narrow widths.
