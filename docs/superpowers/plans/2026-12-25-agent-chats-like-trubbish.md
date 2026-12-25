# Every Agent Chat Like Trubbish's: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prompting Time's composer and Wooper's Ask panel use Ditto's compact `AgentPicker`, `ContextRing`, and `ComposerChip`, as Trubbish's chat does. Ditto's picker gains an opt-in Auto entry for Prompting Time's router.

**Architecture:** Ditto adds four opt-in props to `AgentPicker`: `auto`, `extraEfforts`, richer `ais`, and `onSwitchAi`. They ship in the unpublished 0.19.0. Prompting Time then:
- takes eevee-chat's model lists;
- saves a model per provider, per conversation, which a new session starts with;
- gains a routing-profile request;
- rebuilds its composer on the picker.

Wooper adds `ask-choices` and `ask-choose`, shaped like Trubbish's `chat-choices` and `chat-choose`, and draws the picker, ring, and level chip in its Ask panel.

**Tech Stack:** Solid 2 and TypeScript (solid-ditto, Prompting Time's frontend, Wooper's page), Rust (Prompting Time core/api/tauri, Wooper), SQLite migrations (sqlx), eevee-chat at rust-eevee `bef9d0f`.

**Spec:** `docs/superpowers/specs/2026-12-25-composer-chips-design.md` (in prompting-time).

## Global Constraints

**Repos:**

| Repo | Worktree | Branch | Starts from |
|---|---|---|---|
| solid-ditto | `~/ditto-0.19` | `v0.19` | `8b09897`, 0.19.0 unpublished |
| prompting-time | `~/pt-composer` | `composer-chips` | holds the spec |
| wooper | new `~/wooper-chat`, from origin/master after the running follow-ups land | — | — |
| Golem, Rotom, Trubbish | — | — | origin/main |

**Ditto version:**
- These changes ship in 0.19.0, which isn't published yet. Add them to the 0.19.0 entry in `docs/DESIGN.md`.
- Don't bump past 0.19.0.
- Don't `npm publish`: Matt publishes, with browser approval.

**eevee:** stays at `bef9d0f5e6b265285725300b9cf3a87b71c9ea7d`. Prompting Time adds `eevee-chat` at that rev.

**Product rules:**
- No compatibility code for formats nothing writes.
- Public repos: no personal paths, employer names, or real IDs.

**Behavior that must not change:**
- What Prompting Time's router decides, and every thinking choice of today: Auto, Provider default, and each level. All stay reachable.
- An ask on this Mac never runs at `full`.
- Disabled states stay as today: while submitting, while a child conversation runs, and while an interruption is pending.

**Each repo's checks:** run the AGENTS.md checks. Then a Wooper review, `bin/wooper review-local-work <worktree> --base origin/<main|master> --committed --wait --json`, then a fast-forward push.

## Review Focus

1. **Narrow windows:** Send and Interrupt stay visible and uncovered at the narrowest window and at 1024px, and nothing overflows the composer box. Task 7's browser check.
2. **Switching AI while a turn runs:** choosing another AI from the picker still opens the interrupt confirmation, and nothing switches until it's confirmed. Task 6 test.
3. **A last choice that's no longer available:** if the remembered provider is now unavailable, or the conversation can't route, a new conversation starts on Auto. Task 6 test.
4. **Model list fails to load** (CLI missing, offline, or slow): the picker shows the current choice alone, disabled, and Refresh retries. Nothing throws. Tasks 5 and 6 tests.
5. **Job chats and local reviews in Wooper:**
   - `ask-choose` on a swarm, capture, or fix chat is refused;
   - on a locked local review the selection bar offers Ask but not Comment;
   - with no button to offer, the bar doesn't appear.

   Tasks 9 and 10 tests.

---

## Phase A: Ditto (`~/ditto-0.19`)

### Task 1: `AgentPicker` Auto entry and routing profiles

**Files:**
- Modify: `src/chat/AgentPicker.tsx`
- Modify: `src/chat/index.ts`, which exports the new type
- Test: `src/chat/AgentPicker.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  export interface AgentPickerAuto {
    label: string;            // face while chosen, e.g. "Auto · Best fit"
    description?: string;     // the Auto row's line in the menu
    chosen: boolean;
    onChoose(): void;
    detail?: string;          // face tooltip while chosen, e.g. what Auto ran last turn
    efforts?: readonly string[];  // effort levels offered while Auto is chosen (no model list then)
    profiles?: readonly { value: string; label: string; description?: string }[];
    profile?: string;
    onProfile?(value: string): void;
  }
  // AgentPickerProps gains: auto?: AgentPickerAuto
  ```

**Behavior to build:**
- **Compact menu:**
  - The first group is "Route". It holds an `Auto` row, checked when `chosen`, and then, when `profiles` is given, a "Routes by" group with one row per profile, `profile` checked.
  - The AI group follows.
  - While `chosen`:
    - the Model group is hidden;
    - the Effort group lists `auto.efforts`, plus the `extraEfforts` from Task 2;
    - the face shows `label`, and its title is `detail ?? label`.
- **Row variant:** the AI select lists "Auto" first. While `chosen`, the Model select is hidden.

- [ ] **Step 1: Write the failing tests.** Add to `AgentPicker.test.tsx`:
  - `"lists Auto first and calls onChoose for it"`: render compact with `auto={{ label: "Auto · Best fit", chosen: false, onChoose }}`, open the menu, and click "Auto". Expect `onChoose` called once, and the first menu row to be named "Auto".
  - `"while Auto is chosen shows its label and detail and hides the models"`: the face text is `"Auto · Best fit"`, its `title` equals `detail`, `queryByRole("menuitemradio", { name: /Opus/ })` is null, and the Effort rows equal `auto.efforts`.
  - `"switches the routing profile"`: profiles Best fit, Balanced, and Usage balance with `profile: "bestFit"`. Click "Balanced"; expect `onProfile("balanced")`.
  - `"without auto, nothing changes"`: the existing snapshot of the menu groups equals `["ai", …]` exactly as before.
- [ ] **Step 2:** Run `npx vitest run src/chat/AgentPicker.test.tsx`. Expect the new tests to FAIL.
- [ ] **Step 3: Implement.** Add the `auto` handling in `CompactPicker`'s group builder, which today builds `ais`, model groups, effort, and budget, and in the row variant's AI select.
- [ ] **Step 4:** Run the tests. Expect PASS, and every older AgentPicker test still passing.
- [ ] **Step 5: Commit** `feat(chat): AgentPicker's optional Auto entry, for a product that routes between AIs`.

### Task 2: `extraEfforts`, richer `ais`, `onSwitchAi`

**Files:**
- Modify: `src/chat/AgentPicker.tsx`
- Test: `src/chat/AgentPicker.test.tsx`

**Interfaces:**
- Produces:
  ```ts
  // AgentPickerProps changes:
  ais: readonly { id: Ai; label: string; disabled?: boolean; description?: string }[];
  extraEfforts?: readonly { value: string; label: string; description?: string }[];
  onSwitchAi?(ai: Ai): void;   // when given, choosing another AI calls this instead of onNewChat
  onNewChat?(ai: Ai): void;    // now optional; one of onNewChat or onSwitchAi is required
  ```

**Behavior to build:**
- **Extra efforts:**
  - The `extraEfforts` rows come first in the Effort group, with Auto routing and with a chosen AI alike.
  - Choosing one calls `onChoose({ ...choice, effort: value })`.
  - A `choice.effort` equal to an extra effort's `value` checks that row, and the face shows its `label`.
- **AI entries:** a disabled AI's row is disabled, with `description` as its line. The row variant's option is disabled too.
- **Switching AI:**
  - With `onSwitchAi`, the AI rows' tooltip and description say "Applies from the next turn" instead of `NEW_CHAT`.
  - Choosing an AI calls `onSwitchAi`.

- [ ] **Step 1: Write the failing tests:**
  - `"lists extra efforts first and chooses one"`: expect `onChoose` with `effort: "auto"`, and the face showing "Auto".
  - `"disables an unavailable AI and says why"`: a row named "Codex" with `aria-disabled="true"` and the description text.
  - `"with onSwitchAi, choosing an AI switches rather than starting a new chat"`: `onSwitchAi("codex")` is called and `onNewChat` is not.
- [ ] **Step 2:** Run the tests. Expect FAIL.
- [ ] **Step 3:** Implement in `AgentPicker.tsx`, covering both variants.
- [ ] **Step 4:** Run the tests. Expect PASS, then `npm run typecheck`.
- [ ] **Step 5: Commit** `feat(chat): AgentPicker's extra efforts, disabled AIs, and switching AI in place`.

### Task 3: Docs, gallery, release notes, review, push

**Files:**
- Modify: `docs/REFERENCE.md`, which documents the AgentPicker props
- Modify: `skills/use-solid-ditto/SKILL.md`
- Modify: `docs/DESIGN.md`, the 0.19.0 entry, with a line per new prop
- Modify: `gallery/`, adding a picker with `auto`, profiles, and extra efforts beside today's
- Modify: `scripts/check-gallery.mjs`, so the new picker opens and its menu fits the window

- [ ] **Step 1:** Write the docs and the gallery entry.
- [ ] **Step 2:** Run `npm test && npm run typecheck && npm run build && npm run check:gallery`. Expect all PASS in Chrome and WebKit.
- [ ] **Step 3:** Commit, run the Wooper review, fix valid findings, and push to origin main.
- [ ] **Step 4:** Run `npm pack`, which leaves `solid-ditto-0.19.0.tgz` for Phase B.
- [ ] **Step 5:** Ask Matt to run `cd ~/ditto-0.19 && npm publish`.

## Phase B: Prompting Time (`~/pt-composer`)

Phase B starts once 0.19.0 is on npm.

### Task 4: Take Ditto 0.19.0, and use `allowedUrl`

**Files:**
- Modify: `package.json`, `pnpm-lock.yaml`, `pnpm-workspace.yaml`, following AGENTS.md "Taking a new eevee or Ditto"
- Modify: `src/features/plugins/pageHost.ts`
- Modify: any fixture using `ContextUsage`; it becomes `ContextTokens`, with `last_turn: null` and an all-zero `turns_total`

**Interfaces:**
- Consumes: `allowedUrl(url: string, plugin: { title: string; openUrls: readonly string[] }): string` from `solid-ditto/plugin-page`. It throws the refusal.

- [ ] **Step 1:** Replace `pageHost.ts`'s own URL check with `allowedUrl(text, options.plugin())`. The existing pageHost tests pin its behavior and must pass unchanged.
- [ ] **Step 2:** Run the full frontend checks from AGENTS.md. Expect PASS.
- [ ] **Step 3: Commit** `deps: solid-ditto 0.19.0, and pageHost uses its allowedUrl`.

### Task 5: Runtime: model choices, a model per provider, routing profile

**Files:**
- Create: `crates/prompting-time-core/migrations/0003_model_choices.sql`
- Modify: `crates/prompting-time-core/Cargo.toml`, adding `eevee-chat` at `bef9d0f…`
- Modify: `crates/prompting-time-core/src/store.rs`, `app.rs`, and `providers/mod.rs` (`StartSession`)
- Modify: `providers/eevee.rs` (`start_session`)
- Modify: `crates/prompting-time-api/src/handler.rs` and `wire.ts`
- Modify: `src-tauri/src/commands.rs`
- Modify: `src/bridge/api.ts` and `types.ts`
- Test: `crates/prompting-time-core/src/store/conversation_tests.rs`, plus `app.rs` tests and `providers/eevee.rs` tests

**Interfaces:**
- Produces, in Rust:
  - Migration: `ALTER TABLE conversations ADD COLUMN model_choices_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(model_choices_json) AND length(CAST(model_choices_json AS BLOB)) <= 1024);`
  - `pub type ModelChoices = BTreeMap<ProviderId, String>;` in `domain.rs`. `ConversationSummary.model_choices: ModelChoices` (TS `modelChoices?: Partial<Record<ProviderId, string>>`, optional since a peer that predates it omits it).
  - `App::set_model_choice(conversation_id, provider: ProviderId, model: Option<String>) -> Result<…>`. None removes the provider's entry. The same "active, not observed" guard as `set_thinking_preference` applies.
  - `App::set_routing_profile(conversation_id, profile: RoutingProfile)` updates `conversation_settings.routing_profile`, with the same guard.
  - `App::model_choices(provider: ProviderId, refresh: bool) -> Result<eevee_chat::choices::Choices>` calls `eevee_chat::actions::choices(&<app data dir>/model-choices, ai, refresh)` (Prompting Time has no cache folder; its data folder holds eevee's transcripts too). The `ai` is ProviderId's string, which matches `Ai`.
  - `StartSession.model: Option<String>` (`#[serde(default)]`). The runtime fills it from the conversation's `model_choices[provider]`, and the eevee adapter uses `request.model.or(self.model.clone())` when it opens a session. `ResumeSession.model` too: the runtime resumes the chat's session before each turn, and the adapter opens an idle session holding another model again with the new one, so a choice reaches the next turn (a running turn keeps its model). Codex's shared app-server runs one model, so a Codex choice applies only in a sandbox.
- Produces, as wire commands: `set_model_choice { conversationId, provider, model: string | null }`, `set_routing_profile { conversationId, routingProfile }`, and `list_model_choices { provider, refresh }`, which returns Ditto's `AgentChoices` shape.
- Produces, as store methods in `src/app/store.ts`: `setModelChoice(conversationId, provider, model | null)`, `setRoutingProfile(conversationId, profile)`, and `loadModelChoices(provider, refresh)`, which caches the result per provider in the snapshot as `modelChoicesByProvider`.

- [ ] **Step 1: Write the failing Rust tests:**
  - `set_model_choice_saves_per_provider_and_removes_on_none`
  - `set_routing_profile_updates_the_conversation`
  - Both are refused on an archived conversation and on an observed one.
  - `start_session_takes_the_conversations_model_for_its_provider`: start a session with `model_choices = {claude: "opus"}` and assert the adapter's spawned model is `"opus"`. Use eevee's fake CLI, which records `--model`. With no entry, the adapter's configured model is used.
  - `model_choices_reads_eevee_chats_list`: prefill the lists dir in the format `eevee_chat::choices` writes (see `crates/eevee-chat/src/choices.rs`, `cached`), with `fetchedAt` set to now. Assert the families come back unchanged.
- [ ] **Step 2:** Run `cargo test -p prompting-time-core <names>`. Expect FAIL.
- [ ] **Step 3:** Implement the migration, store, app, adapter, api, and tauri changes, plus the TS bridge types and store methods.
- [ ] **Step 4:** Run the Rust checks from AGENTS.md, plus `vitest run src/bridge src/app` and `tsc -b`. Expect PASS.
- [ ] **Step 5: Commit** `runtime: a model per provider per conversation, the routing profile as a setting, and eevee-chat's model lists`.

### Task 6: The composer on Ditto's picker

**Files:**
- Modify: `src/features/timeline/Composer.tsx`
- Modify: `src/app/NewConversationDialog.tsx`, whose default profile comes from the last choice
- Modify: `src/styles/app.css`, removing the styles the help block, decision line, and native selects used
- Test: `src/features/timeline/Composer.test.tsx` and `src/app/NewConversationDialog` tests

**Interfaces:**
- Consumes: the Task 1–2 props; the Task 5 store methods; the existing `selectProvider`, `setThinkingPreference`, and `setContextBudget`.

**Mapping, so it's unambiguous:**

*What the picker shows:*
- **The `choice` it gets:**
  - `ai`: the pinned provider, or, when the choice is `"auto"`, `conversation.provider ?? the first available provider`;
  - `model`: `conversation.modelChoices[ai]`;
  - `effort`: from the thinking preference: `auto` → `"auto"`, `providerDefault` → `"providerDefault"`, `manual` → its `level`;
  - `context_budget`: the tokens, or undefined for Provider default.
- **`auto`, shown when `capabilities.canRoute`:**
  - `label`: `Auto · ${profileNames[profile]}`;
  - `chosen`: the choice is `"auto"`;
  - `efforts`: today's `effortChoices()`;
  - `profiles`: the three, with their descriptions;
  - `onChoose` → `selectProvider("auto")`;
  - `onProfile` → `setRoutingProfile`.
- **`extraEfforts`:** `[{ value: "auto", label: "Auto", description: "Picks the effort for each turn" }, { value: "providerDefault", label: "Provider default", description: "Your CLI's own setting" }]`.
- **`ais`:** each of `props.providers`, with `disabled: !available` and `description: diagnostic`.
- **`budgets`:** `CONTEXT_BUDGETS`, from Composer.tsx's existing 200k, 300k, 400k, and 500k.

*What a choice does:*
- **`onChoose(next)`:**
  - an effort change → `setThinkingPreference`, with the inverse of the effort mapping above;
  - a model change → `setModelChoice(conversationId, next.ai, next.model ?? null)`;
  - a budget change → `setContextBudget`.
- **`onSwitchAi`** → the existing `selectProvider(ai)`, which keeps the interrupt dialog.
- **`choices`** → `modelChoicesByProvider[ai]`, loaded on open, with `onRefresh` refreshing it.

*Layout:*
- **Preview:** `<ComposerChip>` in `toolbar`, icon only, with `label` "Preview Markdown" or "Edit Markdown".
- **Removed:** the provider, Thinking, and Context selects; the help IconButton and its block; and the footer `thinking-decision` span.
- **Kept as `notice`:** the `unreportedChoice` explanation and the retry note.
- **The tooltip (`auto.detail`, or the picker's `title` when pinned):**
  - from `thinkingDecision` and `thinkingConfiguration`: `Last turn: ${preference auto ? "Auto ran" : "ran"} ${providerNames[provider]} at ${effortName(requested)} effort; your CLI is set to ${effortName(configured)}.`, then the decision's reason;
  - with no decision, nothing extra;
  - while a turn runs, `"Applies from the next turn."` is appended.

*The last choice:*
- `localStorage["prompting-time.composer-choice"]` is `{ "kind": "auto", "profile": RoutingProfile } | { "kind": "provider", "provider": ProviderId, "model"?: string }`, written on each choice.
- A new conversation's composer starts from it.
- If the provider is unavailable, or the conversation can't route, it starts on `"auto"`.
- The NewConversationDialog's routing profile defaults to its `profile` when the choice is Auto.

- [ ] **Step 1: Write the failing tests** in `Composer.test.tsx`:
  - `"shows the picker by Send with Auto chosen and the profile in its label"`
  - `"choosing an effort saves the thinking preference, including Auto and Provider default"`
  - `"choosing a model saves it for that provider"`
  - `"choosing another AI while a turn runs asks to interrupt first"` (Review Focus 2)
  - `"the tooltip says what Auto ran last turn, in words"`, which checks the exact sentence above
  - `"a remembered provider that is unavailable starts the composer on Auto"` (Review Focus 3)
  - `"models that fail to load leave the choice alone, disabled, and Refresh asks again"` (Review Focus 4)
  - `"has no help button and no decision line"`

  Also update the existing tests that drove the old selects.
- [ ] **Step 2:** Run `vitest run src/features/timeline/Composer.test.tsx`. Expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run vitest on the touched folders, then `tsc -b`, `eslint`, and `vite build`. Expect PASS.
- [ ] **Step 5: Commit** `composer: Ditto's picker by Send, as the plugin chats have`.

### Task 7: Browser check for the composer's layout

**Files:**
- Modify: `scripts/check-browser.js`, adding a check
- Modify: `tests/browser/`, reusing the existing thinking fixture (`thinking-fixture.ts`)

- [ ] **Step 1:** Add `checkComposerLayout()`. At the narrowest window the app allows and at 1024×768, open a conversation with the picker on Auto and a long profile label. Assert:
  - Send's bounding box lies inside the window, and `document.elementFromPoint` at its centre is Send or its child;
  - every element under `.composer` has a right edge ≤ the box's right edge.
- [ ] **Step 2:** Run it against the pre-change code: `git stash` Task 6's changes, or check out the parent commit in a temp worktree. Expect the check to FAIL at 1024, the bug in Matt's screenshot.
- [ ] **Step 3:** Run it on the branch. Expect PASS.
- [ ] **Step 4: Commit** `check-browser: Send stays visible and the composer keeps inside its box`.
- [ ] **Step 5:** Run the full AGENTS.md checks, the Wooper review, and a push.

## Phase C: Wooper (`~/wooper-chat`) and the plugins

### Task 8: Plugins take Ditto 0.19.0

**Files:**
- Golem: `page/package.json` and its lockfile; `page/src/fixtures.ts`, where `ContextUsage` becomes `ContextTokens`; `hillclimb/chatTypes.ts`, which uses `ChatWindow`
- Rotom and Trubbish: `page/package.json` and lockfile
- Wooper: `page/package.json` and lockfile. Also the comments that mention `ANSWER_TIMEOUT_MS` in `page/src/protocol.ts` and `store.ts`, and `ChatWindowFields`, which becomes Ditto's `ChatWindow`.

- [ ] **Step 1:** Make the changes in each repo, then run the page tests, typecheck, and build, plus Golem's `check:layout` and Wooper's `check:webkit`. Expect PASS.
- [ ] **Step 2:** Commit `deps: solid-ditto 0.19.0` in each repo, then run each repo's Wooper review and push. Wooper's change is pushed together with Tasks 9–10.

### Task 9: Wooper: `ask-choices`, `ask-choose`, and the chat's choice in `show`

**Files:**
- Modify: `src/main.rs`, which dispatches the commands
- Modify: `src/ask_chat.rs`, which holds the logic, mirroring Trubbish's `src/chat.rs` `choices` and `choose` (~lines 860–900)
- Modify: `prompting-time-plugin.json`, with two actions, `confirm: false`, timeouts like Trubbish's
- Modify: `page/src/protocol.ts`
- Test: `tests/blackbox/` (the asks file), plus unit tests in `ask_chat.rs`

**Interfaces:**
- Produces:
  - `wooper ask-choices [--refresh] <ai>` returns eevee-chat's `Choices` JSON. Its lists live in `$XDG_CACHE_HOME/wooper/model-choices`.
  - `wooper ask-choose <run-id> --chat <id> <choice-json>`, through `eevee_chat::actions::choose`. It's refused, with a message, for:
    - a chat whose kind isn't `ask` (swarm, capture, or fixes);
    - another AI than the chat's;
    - a model or effort the list doesn't offer;
    - a budget the AI doesn't take.

    It returns the chat as `show-review --asks` would.
  - `AskChat` in `protocol.ts` and its Rust source gain:
    - `choice: { ai: string; model?: string; effort?: string; context_budget?: number }`;
    - `level: string`, the ask's mode as eevee-chat records it;
    - `place: "mac" | "provider"`.

- [ ] **Step 1: Write the failing tests:**
  - `ask_choices_lists_the_ais_models`
  - `ask_choose_sets_the_next_messages_model`
  - `ask_choose_refuses_a_swarm_capture_or_fix_chat` (Review Focus 5)
  - `ask_choose_refuses_another_ai`
  - `show_review_asks_carries_choice_level_and_place`
- [ ] **Step 2:** Run `cargo test --test blackbox asks` and the unit tests. Expect FAIL.
- [ ] **Step 3:** Implement. Keep each ask's level as today: the only change is reporting it.
- [ ] **Step 4:** Run fmt, clippy `-D warnings`, the targeted tests, then the full black-box suite once. Expect PASS.
- [ ] **Step 5: Commit** `asks: choose an Ask conversation's model and effort, as Trubbish's chat does`.

### Task 10: Wooper page: the picker, ring, and chip, Ask on local reviews, no empty bar

**Files:**
- Modify: `page/src/review/Ask.tsx`: `AskChatView`, `SelectionBar`, `AskPanel`'s composer gate
- Modify: `page/src/store.ts`, adding `askChoices(ai, refresh)` and `askChoose(runId, chatId, choice)`
- Test: `page/src/review/Ask.test.tsx`, `page/src/review/localReview.test.tsx` (create it if absent), `page/src/review/Selection.test.tsx`, or the existing file for the selection bar

**Interfaces:**
- Consumes: Task 9's actions and `AskChat` fields; Ditto's `AgentPicker`, `ComposerChip`, and `CONTEXT_BUDGETS`.

**What each part shows:**
- **The picker:** `AgentChat`'s `composerToolbarEnd` gets `<AgentPicker variant="compact" ais={AIS} choice={chat.choice} choices=… onChoose=… onNewChat={(ai) => props.ask.ask(null) with that AI} />`, only when `kind` is `"ask"` or absent.
- **The ring:** `contextBudgets={CONTEXT_BUDGETS[choice.ai]}`, `contextBudget`, and `onContextBudget` → `askChoose`.
- **The level chip:** `composerToolbar` gets `<ComposerChip label=… title=…>` with no `items`, read-only:

  | `place` | Chip | Tooltip |
  |---|---|---|
  | `mac` | "Auto", "Smart", or "Workspace", by AI | what that mode lets the agent do |
  | `provider` | "Full, in the review's sandbox" | the sandbox has no GitHub login and reaches only the work network |

- **Local reviews:**
  - drop `!store.isLocal()` from the Ask button in `SelectionBar` and from the panel's `Composer` gate, and remove the local-only fallback text in `EmptyState`;
  - keep the `isLocal` gates on Swarm, Capture, Comment, and drafts.
- **Empty bar:** `SelectionBar` renders the toolbar only when at least one of Ask, Comment, or Explain would show.

- [ ] **Step 1: Write the failing tests:**
  - `"a plain Ask conversation shows the picker, ring, and level chip; a swarm chat shows no picker"`
  - `"choosing a model calls ask-choose with the chat"`
  - `"an ask on a provider says Full, in the review's sandbox"`
  - `"on a local review, selecting text offers Ask but not Comment"` (Review Focus 5)
  - `"with nothing to offer, the selection bar doesn't appear"`
  - `"the Ask panel on a local review has a message box"`
- [ ] **Step 2:** Run `npx vitest run src/review`. Expect FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run page `npm test`, typecheck, build, and `check:webkit`. Expect PASS.
- [ ] **Step 5:** Commit, update README and `skills/use-wooper` for the two actions and Ask on local reviews, run the Wooper review, and push Tasks 8–10 together.

## After the plan

- **Install:** rebuild and sign Prompting Time, which has a migration, so back up the database first. Rebuild Wooper's binary and page, and the other plugin pages. Matt quits and reopens Prompting Time once.
