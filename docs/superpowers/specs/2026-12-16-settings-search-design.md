# Settings search in Whooper, Golem, and Prompting Time

Status: draft for Matt's approval, 2026-12-16. A small change: this is the short design.

## Intent

Matt wants to find a setting by typing, as VS Code's settings editor allows, in Whooper's Settings
tab, Golem's Settings page, and Prompting Time's settings. The lists are long enough (Whooper's
schedule, review, poll, agents, and cache groups) that scrolling for one field is slow.

## What exists

All three settings screens draw their fields with the settings-form logic in `solid-ditto` (Matt's
component library, `github.com/mattliu-mygit/solid-ditto`): `settingFields` turns a JSON Schema into
a tree of `SettingField`s (groups, numbers, text, lists, switches, choices), each with a `path`,
`title`, `description`, and for choices `options`. Whooper's tab is `page/src/Settings.tsx`, Golem's
page `page/src/Settings.tsx`, and Prompting Time's plugin settings form
`src/features/agents/PluginSettings.tsx`, which edits Whooper's and Golem's settings too. Prompting
Time has no settings of its own yet; the execution providers' settings screen (execution providers,
plan 4) is its first, and gets the search too. Whooper and Prompting Time use `solid-ditto` 0.1.0;
Golem uses 0.6.0.

## Approaches

- **One implementation in `solid-ditto` (chosen, Matt's call to confirm).** A search function and a
  search box in the library, which the three screens call, so a query finds the same settings
  everywhere. Costs: publishing `solid-ditto` 0.7.0, moving Whooper and Prompting Time from 0.1.0
  (the changes between are chart breaking changes the two don't use, plus settings-form fixes), and,
  for Prompting Time, an exact-version entry in `pnpm-workspace.yaml`'s `minimumReleaseAgeExclude`
  for `solid-ditto@0.7.0`, as 0.1.0 had, until it's a week old. That file is a security setting, so
  it changes only with Matt's say-so.
- **A copy of the search code in each product.** No publish or upgrades, but three copies to keep
  alike, which is what the shared settings-form logic exists to avoid.

## Behavior

- A search box at the top of the settings, labelled "Search settings", with the count of matching
  settings ("4 of 37 settings") once there's a query.
- Matching is case-insensitive. The query splits on spaces, and a setting matches when every word
  appears in its searchable text: its title, description, unit, choice options, its path joined with
  dots (`review.timeout_minutes`) and with spaces (`review timeout minutes`), and the titles of the
  groups it sits in. A group whose own title or description holds every word shows all its fields.
  A group shows only when it or one of its fields matches.
- Matched words are highlighted in titles and descriptions.
- With no match: "No settings match “query”." and a Clear button.
- `/` focuses the box when the focus isn't in a text field; Esc in the box clears it.
- Searching hides fields; it never drops their unsaved edits. Save still sends every change, and
  when changed fields are hidden, a line says "2 changed settings are hidden by the search."
- Not in scope: fuzzy matching, VS Code's `@modified` and other filters, and matching settings by
  their current values.

## Done when

The three screens and Prompting Time's plugin settings form use the library's search, each with a
test that types a query and sees only the matching fields, and Whooper's and Prompting Time's other
tests pass on `solid-ditto` 0.7.0.
