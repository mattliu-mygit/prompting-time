# Every chat like Trubbish's, round 2

Follows `2026-12-25-composer-chips-design.md`, which gave Prompting Time's composer and Wooper's Ask
panel Ditto's compact AgentPicker. Matt, looking at Trubbish's composer next to Prompting Time's:
"why can't we have the nicer UI here like in Trubbish… unify the UI a bit more; context ring and
stuff is worthy. I don't see why the context settings are in the model settings." Decided with him:

- Don't merge Prompting Time's runtime with eevee-chat, and don't put Auto routing in eevee or the
  plugins. Prompting Time keeps its own Auto, with "Routes by", in its picker.
- Every chat's composer has the same three parts as Trubbish's: a chip on the left for how the
  agent runs, the context ring by Send (its popover holds "Compacts at"), and the compact picker
  by Send naming the model and effort.
- Wooper and Golem start new chats on their own suggested model: Wooper's `ask_model`, Golem's
  Chat agent model setting.

## Approaches

1. **Composer parity on each product's own runtime (chosen).** Prompting Time records the token
   counts eevee already reports and draws Ditto's ring; each plugin fixes its gaps. Small, and what
   Matt sees changes everywhere.
2. **Move Prompting Time's conversations onto eevee-chat.** One runtime, the ring for free, but it
   means rebuilding worktrees, handoffs between AIs, routing, the cloud instance, sub-conversations
   and in-app approvals on a simpler chat layer. A large rewrite Matt would barely see. Rejected.
3. **Estimate context from the transcript's size.** No runtime change, but wrong for cache reads
   and compaction. Rejected.

## 1. Ditto 0.19.2 (unpublished; additions before Matt publishes)

- Already in: the composer's right side keeps the ring and picker visible at 240–320 px;
  `auto.disabled` / `disabledReason`.
- `defaultModel?: { label?; description? }`: what the picker's Default row means in a product
  (Wooper: "Wooper's ask model · opus"; Golem: "Golem's chat model · swe-2-high"). Products that
  pass nothing keep "Default" / "The AI's own default model".
- Export `ContextRing` (and its props type) from `solid-ditto/chat`, so a page on `Composer` rather
  than `AgentChat`, Prompting Time's, draws the same ring with the same budget popover.

## 2. Prompting Time

- **Context data.** The eevee adapter maps eevee's `Event::Usage` (used, window) and the turn's
  token counts into a provider event; the runtime keeps, per conversation, the latest `used`,
  `window`, the last turn's tokens, and the running total, in eevee-chat's `ContextTokens` shape
  (`compacts_at` from the conversation's context budget). It is saved with the conversation
  (migration), carried on `ConversationSummary` as `context`, and `null` until a turn reports.
  A handoff to another AI starts the new session's numbers fresh, as a new session does.
- **Composer.** Left: a read-only mode chip ("Asks first" for Claude and Devin, whose calls wait
  for approval in the app; "Workspace sandbox" for Codex), with a tooltip saying what that means;
  then Preview. Right: `ContextRing` with the budget sizes (Prompting Time's 200k–500k list) in its
  popover, then the picker. "Compacts at" leaves the picker (`budgets` no longer passed).
- **Picker face.** Pinned: the model and effort, as Trubbish's ("Opus 5.5 High"; Default shows the
  AI's name). Auto: "Auto · " plus what Auto ran last turn ("Auto · Claude Opus 5.5 High"), or
  "Auto · Best fit" before any turn. Auto and Routes by stay. While switching is blocked, Auto is
  shown unavailable (`auto.disabled`) with the reason.

## 3. Wooper

- A new Ask conversation's choice names Wooper's `ask_model` for its AI (`next_choice`), so the
  picker checks the real model; the Default row says "Wooper's ask model · <model>".
- Ask conversations from before choices were recorded take their AI from the agent they ran
  (`agent` in their settings), so `ask-choose --chat` works on them and they show the picker,
  instead of "Start a new conversation to choose its model".
- Drop the `flex-basis` workaround (Ditto 0.19.2 fixes it).

## 4. Golem

- A new chat starts on the Chat agent and Chat agent model from Settings, and the Default row says
  "Golem's chat model · <model>" (or the AI's own default when the setting is blank).
- Chats from before choices were recorded take their AI from their harness preset, so every chat on
  Devin, Claude Code or Codex shows the picker. Cursor and a custom command keep no choice: their
  composer shows the harness name as a read-only chip in the picker's place, saying why.

## 5. Trubbish and Rotom

- Take Ditto 0.19.2. Nothing else unless the audit finds a gap against the shape above.

## Not changing

- Prompting Time's permissions: the chip only reports them.
- Routing decisions, effort choices, and every option a picker offers today.
