---
name: build-prompting-time-plugin
description: Use when writing, changing, or debugging a Prompting Time plugin - its prompting-time-plugin.json manifest, actions, confirm actions (--print / --expect), status format 2, needs, run lock, progress lines, settings schema, or page - or when a plugin won't install, start, show its status, or run a confirmed action.
---

# Build a Prompting Time plugin

A plugin is a folder Prompting Time runs: a manifest, `prompting-time-plugin.json`, at its top,
and the commands and page it names. Prompting Time starts its start command, runs its actions
(from the sidebar row, Needs you, a page, or Settings), and shows its status and page. The
references, which win over this skill:

- `docs/prompting-time-plugin.schema.json`: every manifest key.
- `docs/plugin-contract.md`: what Prompting Time expects of each command.
- `docs/plugin-status-v2.schema.json`: what the `status` action prints.
- `examples/plugin/`: a manifest with every optional key, and a settings schema; the
  `examples/README.md` section "The plugin manifest" explains them.
- README's "Plugins": what the user sees.

## The manifest

Copy `examples/plugin/prompting-time-plugin.json`. Required: `manifest_version` (1), `name`
(`^[a-z][a-z0-9-]*$`; it names the plugin's folder, state folder, and page address), `title`,
`version` (three numbers), `description`, `start` (path then arguments), `prerequisites`
(programs looked for on `PATH`, each with `purpose`, optionally `only_when` a setting),
`page` (`entry`, `protocol: 2`), `settings` (path of a JSON Schema), and `actions`. Each action
has `name`, `title`, `description`, `command`, `confirm`, and optionally `timeout_seconds`.

Names with a meaning of their own (none may be `confirm`):

| Action | Prompting Time runs it | It should |
| --- | --- | --- |
| `status` | with no arguments, at most every 2 s | print JSON, format 2 when the manifest has `status` |
| `round` | for Poll now | run a round of work now |
| `pause`, `resume` | for Pause / Resume (both must exist) | pause or resume scheduled work |
| `get-settings` | for the Settings tab | print the settings as one JSON object |
| `save-settings` | with the changed settings as **one JSON object argument** | check and save, or exit nonzero with the reason on stderr |

Every command runs in the plugin's folder, in its own process group, with **stdin closed**, and
gets `XDG_STATE_HOME` and `XDG_CACHE_HOME`. Keep state in `$XDG_STATE_HOME/<name>` (default
`~/.local/state/<name>`) and what can be made again in `$XDG_CACHE_HOME/<name>`. Without
`timeout_seconds`, the five actions above get 120 s and the rest 6 hours. A refusal is a nonzero
exit with the reason on stderr.

In Rust, `get-settings` and `save-settings` are `prompting_time_plugin::settings::Schema`: build
one from the settings schema (`include_str!`) and a header comment, then `read(&state)` and
`save(&state, &changes_json)`. It keeps the settings in `<state folder>/settings.toml`, fills
each missing key from its property's `default`, a table's members too, removes a key a save sets
to null (an emptied field) so it takes its default again, refuses what the schema refuses, keeps
the file's comments, and keeps both changes of two saves at once. Put checks the schema can't
state in `with_check`.

## Confirm actions

Mark `"confirm": true` on any action that acts outside this Mac (posting, pushing, deleting).
Prompting Time then:

1. Runs it with `--print` last. It must change nothing outside this Mac, save the request text
   it would run in a file in the state folder (UTF-8, at most 1 MiB, an absolute path with no
   whitespace), print that path, and print `fingerprint: <sha256 of the file, lowercase hex>` as
   the last line. The user reads that text.
2. After the user confirms, runs it again with the same arguments plus `--expect <hex>`. It must
   **build the request again now** (never read the saved file back, since a later preview may
   have replaced it), compare fingerprints, and exit **13** if they differ; Prompting Time then
   shows the new request.

Accept only `--print` and `--expect` spelled out in full, at the end, and refuse them anywhere
else. **Refuse `--expect` when `EEVEE_CHAT_AGENT` is set**: an agent started this process, and
only the user confirms. **Refuse `--expect` unless the parent process is Prompting Time** (the
crate checks the parent's code signature on a Mac and the server binary on Linux), so
`bin/<name>` must `exec` the binary. As an agent, never run a confirm action with `--expect`
yourself or compute a fingerprint to pass it: the plugin refuses it from your shell ("only
Prompting Time's confirmation runs this; nothing ran"). Ask the user to confirm in Prompting Time.

A plugin's own tests run `--expect` themselves: set `PROMPTING_TIME_PLUGIN_TEST_CONFIRM=1`
(`confirm::TEST_CONFIRM_VAR`) in the process under test. Only debug builds read it, so
`cargo test` sees it and an installed release build ignores it; install plugins from release
builds.

In Rust, the crate does all of this:

```rust
use std::path::Path;
use prompting_time_plugin::confirm::{self, Outcome, Refusal};

fn send(mut args: Vec<String>, state: &Path) -> i32 {
    let mode = match confirm::parse(&mut args) {   // takes --print / --expect <hex> off the end
        Ok(mode) => mode,
        Err(why) => { eprintln!("{why}"); return 2; }
    };
    let request = format!("Post this reply on example-org/widgets#7:\n\n{}", args.join(" "));
    let file = Path::new("requests/send.txt");      // relative to the state folder
    match confirm::confirm(&mode, &request, state, file, &mut std::io::stdout()) {
        Ok(Outcome::Printed) => 0,                  // --print: nothing else may happen
        Ok(Outcome::Confirmed) => { /* post the reply */ 0 }
        Err(Refusal::Changed) => { eprintln!("{}", Refusal::Changed); confirm::CHANGED_EXIT }
        Err(why) => { eprintln!("{why}"); 1 }      // StartedByAgent, NotFromPromptingTime, ...
    }
}
```

An action listed in `status.item_actions` gets `--item <id>` after its fixed arguments, and a
confirm row action still gets `--print`/`--expect` after that.

## Status format 2

Declare `"status": {"format": 2, "groups": [{"id", "title", "needs_you", "order"}],
"item_actions": [...]}`; group ids are unique lowercase-kebab. The `status` action prints
`format`, `blockers`, `items` (at most 50, each in a declared group, `updated_at` ISO 8601 with
an offset, `route` starting with `/`), `truncated`, and optionally `agent` (`words`, `dot`) and
`paused: true`. Dots: `error`, `attention`, `success`, `running`, `idle`. Items in `needs_you`
groups appear in the sidebar's Needs you; blockers list first. In Rust:
`prompting_time_plugin::status::Status::new(agent, blockers, items, paused)`, then print it with
`serde_json`; it truncates to 50 and sets `truncated`.

## Start command, run lock, progress

- The start command holds `<state folder>/run.lock/pid`. Prompting Time starts it unless a live
  process whose command line names the start program holds the lock. In Rust:
  `prompting_time_plugin::run_lock::take(&state, prompting_time_plugin::RUN_LOCK, "example-plugin", |_| Ok(()))`;
  dropping the lock releases it. Find the state folder with
  `eevee_os::dirs::state_dir("example-plugin", None)`, and stop on SIGTERM with
  `eevee_os::signals::catch()` (Prompting Time sends SIGTERM on quit, SIGKILL 5 s later).
- Report a step with `prompting_time_plugin::progress::report("Committing fix 2 of 4")`, or from
  a shell: `printf '%s\n' "$step" > "$PROMPTING_TIME_PROGRESS.tmp" && mv "$PROMPTING_TIME_PROGRESS.tmp" "$PROMPTING_TIME_PROGRESS"`.
- Never edit Prompting Time's files: the plugin record `<plugins folder>/<name>.json`, its copy
  of the plugin, or its log. Change the plugin's own files and reinstall.

Depend on the crate by commit; it pins its own `eevee-os`, so use the same eevee rev (see the
`use-eevee` skill, "Taking a new eevee"; `cargo tree -i eevee-os` must show one):

```toml
prompting-time-plugin = { git = "https://github.com/mattliu-mygit/prompting-time", rev = "<commit>" }
```

In tests, check your manifest and status output against `prompting_time_plugin::schemas::MANIFEST`
and `schemas::STATUS_V2` (as `crates/prompting-time-plugin/tests/examples.rs` does).

## Needs and execution

- `needs`: `machine_storage` (the cloud instance's storage helper may measure, remove, and hold
  files under `/data` and `/tmp`; removes and holds need a confirmed request naming the entry's
  id) or `forge_key` (commands get `WANDB_API_KEY` on the cloud instance). The user allows each at
  install or later in Settings → the plugin → Access; on the Mac a need gives nothing. Ask for
  none you don't use.
- `execution`: `{"section", "jobs": [{"key", "label", "local_only"?}], "settings": [...]}` lists
  the plugin's jobs in Settings → Execution, which writes the `[<section>]` table of eevee's
  config. The plugin reads that config itself when a job starts.

## The page

`page.entry` is an HTML file in a folder of its own (such as `page/dist/index.html`), built as
one file with relative asset paths (Vite `base: "./"`). It loads in a frame sandboxed to scripts
and forms' submit events (a submit handler runs; the CSP blocks the submission itself), with no fetches, and talks to Prompting Time only by postMessage, page protocol 2: it sends
`ready`, then `call {id, action, args}`, and gets `result {reply_to, json}` or
`error {reply_to, message, stage?, exit_code?, stderr?, truncated?}`; unasked it gets
`open {route}`, `changed {files}`, and `theme {mode}`. Links go through `open_url` (origins in
`page.open_urls`), images and PDFs through `open_file` (folders in `page.open_files`). Use
`solid-ditto/plugin-page` for the messages and `solid-ditto` for the components (the
`use-solid-ditto` skill).

- The page may compile WebAssembly (`'wasm-unsafe-eval'`; still no `eval`) and start Web Workers,
  but only from a `blob:` URL it makes (Vite's `?worker&inline`): the frame's origin is opaque, so a
  worker from the page's own `pt-plugin:` files is refused, and the policy refuses a `data:` one. A
  worker fetches nothing either.
- Hashed build files (`assets/index-B7NvPNne.js`) are kept for as long as the window runs, and the
  HTML entry and every other file are read again at each load, so never rewrite a hashed file in
  place.
- Prompting Time keeps the last 3 pages the user opened loaded and hides the others: a hidden page
  keeps running and gets answers and `theme`, but its `changed` notices wait and arrive merged into
  one when it shows again. An update or reinstall loads the page anew.
- An action's output past 8 MiB reaches the page as an error (`truncated: true`), with none of it.
  Read what grows in windows: `chat-read <chat> [--limit N] [--before <seq>] [--after <seq>]`
  printing the chat with a window of `items`, newest last, and `first_seq`, `has_older`,
  `has_newer`, and `total` (eevee-chat's `actions::read_window`); lists with
  `--limit N [--cursor <c>]` printing `{"items", "next_cursor"}`; and one read of the same action
  and arguments at a time, as `createReader` runs them from solid-ditto 0.18.0, which the plugins
  take when Prompting Time does (docs/plugin-contract.md, "Reads that grow").

## Install and try it

During development, in Prompting Time: **Add plugin…** → "Run a plugin folder in place", and pick
the folder. Prompting Time checks the manifest and the prerequisites, starts it, and runs it from
there; its start command's output is in the Logs tab. Releases are a `.tar.gz` holding one folder,
installed from a URL or archive with its SHA-256.

## Common mistakes

- Reading `save-settings`' input from stdin: it is one JSON argument; stdin is closed.
- `--print` that posts, pushes, or calls a paid API: it may only save and print the request.
- `--expect` that reads the saved file instead of rebuilding the request, or skips the
  `EEVEE_CHAT_AGENT` or parent check.
- A `bin/<name>` script that runs the binary without `exec`: the binary's parent is then the
  script, and `--expect` is refused.
- Installing a debug build, which honors `PROMPTING_TIME_PLUGIN_TEST_CONFIRM`.
- A request file path with a space, or outside the state folder.
- Marking `status`, `round`, `pause`, `resume`, `get-settings`, or `save-settings` `confirm`.
- An item whose `group` the manifest doesn't declare, or whose row action isn't in
  `item_actions`: Prompting Time drops it silently.
