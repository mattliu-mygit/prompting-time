# Settings search Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A VS Code-style search box in Whooper's Settings tab, Golem's Settings page, and Prompting Time's plugin settings form, all running one search from `solid-ditto`.

**Architecture:** `solid-ditto` gains `searchSettingFields` (a pure function over the `SettingField` tree), `SettingsSearch` (the box and its count), and `Highlight` (marks matched words). Version 0.7.0 is published, and each product moves to it and wraps its existing field list with the search.

**Tech Stack:** SolidJS 2, TypeScript, vitest with @solidjs/testing-library, `solid-ditto`.

**Spec:** `~/repos/prompting-time/docs/superpowers/specs/2026-12-16-settings-search-design.md`

## Global Constraints

- Box label "Search settings"; count text "{n} of {total} settings"; no-match text "No settings match “{query}”." with a "Clear" button; hidden-edits text "{n} changed setting is hidden by the search." / "{n} changed settings are hidden by the search."
- Matching: case-insensitive; every space-separated word must appear in the setting's searchable text (title, description, unit, choice options, path joined with `.` and with spaces, and its groups' titles).
- `/` focuses the box when the focus is not in an input, textarea, select, or contenteditable; Esc in the box clears it.
- Searching never drops a draft value; Save sends every change.
- Publishing `solid-ditto` 0.7.0 to npm, and adding `solid-ditto@0.7.0` to Prompting Time's `minimumReleaseAgeExclude`, each need Matt's explicit go-ahead at that step. Work in `~/repos/solid-ditto` (a fresh clone of `git@github.com:mattliu-mygit/solid-ditto.git`), not the audit checkout in `~/scratch`.

## Review Focus

- A query of only spaces, or punctuation like `.` or `(`: treated as no query or as literal text, never a regex error. Test in Task 1.
- A choice field whose option matches but whose title doesn't (searching `devin` finds the AI choice): shown. Test in Task 1.
- Typing a query, editing a visible field, changing the query so that field hides, then saving: the edit is saved and the hidden-edits line showed. Test in Task 2 (Whooper), repeated in Tasks 3 and 4.
- `/` typed inside a settings text field: types a slash, doesn't jump to the search box. Test in Task 1.
- Schema text with a title containing `<b>` or other HTML: shown as text in highlights, never as markup. Test in Task 1.

---

### Task 1: `solid-ditto` search, box, highlight; release 0.7.0

**Files:**
- Create: `~/repos/solid-ditto/src/settingsSearch.ts`, `src/SettingsSearch.tsx`
- Modify: `src/index.ts` (exports), `docs/REFERENCE.md` (the three exports), `package.json` (version `0.7.0`)
- Test: `src/settingsSearch.test.ts`, `src/SettingsSearch.test.tsx`

**Interfaces:**
- Produces:
  - `searchSettingFields(fields: readonly SettingField[], query: string): { fields: SettingField[]; count: number; total: number; words: string[] }`: `fields` is the pruned tree in the original order (groups kept only when they or a descendant match; a group matching on its own title or description keeps all its descendants); `count` and `total` count leaves; an empty or all-space query returns the tree unchanged with `count === total` and `words: []`.
  - `SettingsSearch(props: { value: string; onInput: (value: string) => void; count: number; total: number })`: the labelled search input, the count line while `value` is non-empty, and the global `/` shortcut, removed on cleanup.
  - `Highlight(props: { text: string; words: readonly string[] })`: the text with each case-insensitive occurrence of any word in `<mark>`, rendered as text nodes only.

- [ ] **Step 1: Clone and install.** `git clone git@github.com:mattliu-mygit/solid-ditto.git ~/repos/solid-ditto && cd ~/repos/solid-ditto && npm ci && npm test` passes before any change.
- [ ] **Step 2: Write the failing tests** in `src/settingsSearch.test.ts`, over a schema shaped like Whooper's (`schedule` group with `days`, `review` group with `timeout_minutes` (unit `minutes`) and `parallel`, top-level choice `ai` with options `claude`, `devin`, `codex`):
  - `every word must match somewhere in the field or its groups`: `"review timeout"` returns only `review.timeout_minutes` inside the `review` group, `count 1`, `total` = all leaves.
  - `the dotted and spaced path both match`: `"review.timeout_minutes"` and `"timeout minutes"` each find it.
  - `a choice option matches`: `"devin"` finds `ai`.
  - `a group's own title keeps all its fields`: `"schedule"` returns the whole `schedule` group.
  - `an empty or blank query returns everything`: `""` and `"   "` give `count === total` and the original tree.
  - `punctuation is literal`: `"("` and `"."` don't throw; `"."` matches dotted paths.
  And in `src/SettingsSearch.test.tsx`:
  - `slash focuses the box unless typing in a field`: `/` on the body focuses the box; `/` in another text input types a slash and keeps focus there.
  - `escape clears`: Esc in the box calls `onInput("")`.
  - `the count shows only with a query`: `"4 of 37 settings"` with value `"x"`, absent with `""`.
  - `highlight marks words and never renders markup`: `Highlight` of `"<b>Review</b> timeout"` with words `["timeout"]` has one `mark` with text `timeout` and the literal text `<b>Review</b>`.
- [ ] **Step 3: Run them to verify they fail**
  Run: `npx vitest run src/settingsSearch.test.ts src/SettingsSearch.test.tsx`
  Expected: FAIL, modules missing.
- [ ] **Step 4: Implement the three exports**, styled with the library's existing field and muted-text classes so the box sits like other fields.
- [ ] **Step 5: Run the library's gates**
  Run: `npm test && npm run build` (and the repo's type check and lint scripts, as its README names them)
  Expected: all pass.
- [ ] **Step 6: Commit** `feat(settings): searchSettingFields, SettingsSearch, and Highlight (0.7.0)`.
- [ ] **Step 7: Ask Matt to approve publishing 0.7.0**, then `npm publish` and push the commit and tag `v0.7.0`. Stop here until he does.

### Task 2: Whooper's Settings tab

**Files:**
- Modify: `~/whooper-public/page/package.json`, `package-lock.json` (`solid-ditto` `0.7.0`), `page/src/Settings.tsx`
- Test: `page/src/settings.test.tsx`

**Interfaces:**
- Consumes: Task 1's three exports; `FIELDS` from `page/src/settingsForm.ts`.

- [ ] **Step 1: Move to 0.7.0 and run the page's gates unchanged.** `cd page && npm install --save-exact solid-ditto@0.7.0 && npm run typecheck && npm test && npm run build`. Fix whatever the move breaks before adding the search; commit `chore(page): solid-ditto 0.7.0`.
- [ ] **Step 2: Write the failing tests** in `settings.test.tsx`, with the fake host's settings:
  - `searching shows only matching settings with a count`: type `review timeout`; the "Stop a review after (minutes)" field is visible, "Days" is not, and "1 of {total} settings" shows.
  - `an edit hidden by the search is still saved`: type `timeout`, change it to `50`, type `days`, see "1 changed setting is hidden by the search.", click Save; the fake host received `{review: {timeout_minutes: 50}}`.
  - `no match offers Clear`: type `zzz`, see `No settings match “zzz”.`, click Clear, every field shows.
- [ ] **Step 3: Run them to verify they fail**
  Run: `cd page && npx vitest run src/settings.test.tsx`
  Expected: FAIL.
- [ ] **Step 4: Add the search to `SettingsTab`**: a `query` signal, `searchSettingFields(FIELDS, query())` feeding the existing field renderer, `Highlight` in each field's title and description, the hidden-edits line computed from the draft's keys missing from the visible leaves.
- [ ] **Step 5: Run the page's gates**
  Run: `npm run typecheck && npm test && npm run build`
  Expected: PASS.
- [ ] **Step 6: Commit** `feat(page): search settings`.

### Task 3: Golem's Settings page

**Files:**
- Modify: `~/golem/page/package.json`, `package-lock.json` (`solid-ditto` `0.7.0`), `page/src/Settings.tsx`
- Test: `page/src/settings.test.tsx` (create, in the style of `page/src/providers.test.tsx`)

- [ ] **Step 1: Move to 0.7.0**: `cd page && npm install --save-exact solid-ditto@0.7.0`, then run Golem's page gates from `AGENTS.md` (`npm test`, `npm run typecheck`, `npm run build`, `npm run check:types`, `npm run check:layout`).
- [ ] **Step 2: Write the failing tests:** `searching chat finds the chat harness settings` (type `chat harness`; the three `chat_harness*` fields show, the OTel fields don't, the count shows), `an edit hidden by the search is still saved` (as Task 2, with `chat_harness_model`), and `no match offers Clear`.
- [ ] **Step 3: Run them to verify they fail**
  Run: `npx vitest run src/settings.test.tsx`
  Expected: FAIL.
- [ ] **Step 4: Add the search to `Settings`**, as in Task 2, over `fields`.
- [ ] **Step 5: Run Golem's page gates**, including `npm run check:layout`, which fails if the search box makes the page taller than the window.
  Expected: PASS.
- [ ] **Step 6: Commit** `feat(page): search settings`.

### Task 4: Prompting Time's plugin settings form

**Files:**
- Modify: `~/repos/prompting-time/package.json`, `pnpm-lock.yaml` (`solid-ditto` `0.7.0`), `pnpm-workspace.yaml` (exclude entry, with Matt's go-ahead), `src/features/agents/PluginSettings.tsx`
- Test: `src/features/agents/PluginSettings.test.tsx`

- [ ] **Step 1: Ask Matt to approve the release-age exclusion** for `solid-ditto@0.7.0` in `pnpm-workspace.yaml`, replacing the `0.1.0` entry, with the comment's date rule updated (drop it a week after 0.7.0's publish date). Stop until he does.
- [ ] **Step 2: Move to 0.7.0**: `npx -y pnpm@11.19.0 add --save-exact solid-ditto@0.7.0`; check that the lockfile adds no package version under 7 days old other than `solid-ditto` itself; run `vitest run`, `tsc -b`, and `vite build`.
- [ ] **Step 3: Write the failing tests** in `PluginSettings.test.tsx` with a plugin schema of two groups: `searching shows only matching settings with a count`, `an edit hidden by the search is still saved`, `no match offers Clear`, as in Task 2.
- [ ] **Step 4: Run them to verify they fail**
  Run: `node_modules/.bin/vitest run src/features/agents/PluginSettings.test.tsx`
  Expected: FAIL.
- [ ] **Step 5: Add the search** above the plugin's fields, as in Task 2.
- [ ] **Step 6: Run Prompting Time's frontend gates**: `vitest run`, `tsc -b`, `eslint . --max-warnings=0 --ignore-pattern '.agents/**'`, `vite build`.
  Expected: PASS.
- [ ] **Step 7: Commit** `feat(plugins): search a plugin's settings`.
