# Plugin contract

What Prompting Time expects of a plugin beyond its manifest, and what a plugin can expect of
Prompting Time. The manifest's format is [`prompting-time-plugin.schema.json`](prompting-time-plugin.schema.json),
which a plugin ships as `prompting-time-plugin.json` at the top of its folder; the output of a
`status` action in format 2 is [`plugin-status-v2.schema.json`](plugin-status-v2.schema.json). The
README's Plugins section describes what the user sees.

## Install

- A release is a `.tar.gz` (or any archive the `tar` on Prompting Time's `PATH` reads: macOS's
  bsdtar, or GNU tar on Linux) holding exactly one folder, such as
  `whooper-0.1.0/`, with the manifest and the files it names. Prompting Time refuses an archive whose
  SHA-256 is not the one the user gives, a download over 256 MiB, and an archive that unpacks to more
  than 1 GiB or 100,000 files, folders, and links.
- An archive install is copied to `<Application Support>/plugins/<name>/`. A folder install, for
  development, runs the folder in place.
- Installing over a plugin waits for the plugin's running actions to end, stops the copy of its
  start command Prompting Time started, then replaces its files; actions called meanwhile wait for
  the new copy.

## Commands

Every command Prompting Time runs, the start command and actions alike:

- runs in the plugin's folder, in a process group of its own, with stdin closed;
- gets Prompting Time's `PATH` (the README's Development prerequisites list it),
  `XDG_STATE_HOME`, the folder under which the plugin keeps its state, `XDG_CACHE_HOME`, the
  folder under which it keeps what it can make again (Cache folder), and the rest of Prompting
  Time's environment, except, in the cloud instance, the server's own secrets (`PT_BEARER_TOKEN`,
  `PT_FORGE_KEY`, `SLACK_APP_TOKEN`, `SLACK_BOT_TOKEN`, `SLACK_USER_ID`);
- in the cloud instance, gets `PROMPTING_TIME_STORAGE_HELPER`, the storage helper's socket, only
  when the manifest asks for `machine_storage` and the user allowed it (Storage helper);
- in the cloud instance, gets `WANDB_API_KEY`, the Forge key set in the instance's Settings →
  Execution (the CoreWeave provider's key there), only when the manifest asks for `forge_key` and
  the user allowed it; no other plugin's command gets the variable. Prompting Time reads the key as
  it starts each command, so a key set later reaches the next action, and the start command once it
  starts again. On the Mac nothing is passed, and Prompting Time removes `WANDB_API_KEY` from
  every plugin command's environment even when its own has it: eevee's CoreWeave provider reads its
  key from the Keychain;
- gets SIGTERM to its process group when Prompting Time quits, and SIGKILL 5 seconds later.

In the cloud instance each plugin runs as a Linux user of its own, a uid from 20001 up that it keeps
across replacements, with no other groups and no way to gain privileges. It owns its folder, its
state folder, its cache folder, and `HOME`, a folder of its own beside its install
(`<plugins folder>/<name>.home`), and can write `/tmp`, but nothing else of the instance's: not
`XDG_STATE_HOME` or `XDG_CACHE_HOME` beside those folders, the server's process, data, or upgrade
socket, or another plugin's state or cache. Prompting Time creates the state and cache folders, so
a plugin there can't make them itself, and installs a plugin there only from a release, never a
folder in place. The files Prompting Time reads from the plugin's folders
(its manifest and settings schema, its page's files, the files it opens, the run lock, a saved
request, and the progress file) must be regular files of its own: Prompting Time refuses another
user's file, a link where it reads the manifest, settings schema, run lock, or progress, and, on
the Mac too, a pipe or device. Stopping the plugin, replacing it, or quitting kills every process of its user after the
start command's 5 seconds, its running actions and whatever it started in a process group or
session of its own included. So does the end of the last command Prompting Time runs as that user:
a start command that exits on its own, unless an action runs, or the last running action, once
the start command doesn't run. When the instance can't keep a plugin's user apart, such as when it
doesn't run as root, it runs none of that plugin's commands and says why.

## Needs and access

A plugin lists what it asks for beyond its own folders in the manifest's `needs`:

- `machine_storage`: on the cloud instance, Prompting Time's storage helper measures, removes, and
  holds files anywhere under `/data` and `/tmp` for it, except Prompting Time's secrets, database,
  and sockets.
- `forge_key`: on the cloud instance, its commands get the user's Forge key as `WANDB_API_KEY`
  (Commands), which can create sandboxes billed to the user and read and change their Forge
  secrets, so a plugin can run jobs on eevee's CoreWeave provider. Every plugin's user reads eevee's
  config and providers folder, which hold no secret, where `EEVEE_CONFIG` and
  `EEVEE_PROVIDERS_HOME` in its environment name them (`/data/eevee/config.toml` and
  `/data/eevee/providers`).

Prompting Time gives a need only once the user allows it:

- **Install.** The install dialog names each need as a risk, such as "Trubbish can see and remove
  files anywhere on this cloud machine, except Prompting Time's secrets and database." or "Your
  W&B API key: this plugin can create sandboxes billed to you, and read and change your Forge
  secrets and anything else your W&B account can.", with Cancel, Install without access, and
  Install and allow. On the Mac, where plugins run as the user
  and a need gives nothing, it says so in one line instead, with Cancel and Install.
- **Update.** An install over the plugin from the same origin keeps what the user allowed and asks
  only about needs the installed version didn't declare, with Keep `<installed version>` and Update
  and allow; a need the user refused before isn't asked again, and Access allows it later.
- **Origin.** A grant holds for the plugin's name and where it came from: a release's site and the
  first two folders of its URL's path, such as `https://github.com/example-org/widgets`; any
  uploaded or local archive; or a folder by its path. The same name from another origin asks again.
  Prompting Time refuses a release URL whose path holds `.` or `..` folders, a backslash, or a
  character that needs escaping, so the path it fetches is the one its origin names.
- **Access.** Settings → the plugin → Access lists each need allowed, when, and, for
  `machine_storage`, when the plugin last used the helper, to the minute, kept in the plugin's
  record so a restart keeps it, with Remove
  access, and each need the manifest declares but the user refused or took back as not allowed,
  with Allow…, which shows the install dialog's risk again and gives the need on confirm
  (`allow_plugin_access`, the counterpart of `remove_plugin_access`). For `machine_storage`, either
  takes effect at the plugin's next request to the helper. For `forge_key`, either stops every
  process of the plugin, its running actions too, since each keeps the environment it started
  with, and starts its start command again if it ran.
  For `machine_storage` it also says how many entries the helper holds for the plugin (`hold`) and
  their size: Prompting Time deletes each 7 days after it was held, whether or not the plugin still
  has access.

The install request (`install_plugin`) carries the user's answer as `access`, the needs allowed,
or null before the user is asked: then a plugin that declares a need the user hasn't answered gets
the question, and nothing is installed.

## Storage helper

On the cloud instance, where a plugin's user reads only its own folders, the server, which runs as
root, measures, removes, and holds files for a plugin the user allowed `machine_storage`. It listens on the
Unix socket `PROMPTING_TIME_STORAGE_HELPER` names (`/run/prompting-time/storage-helper.sock`), in a
folder of root's (0711) made before any plugin starts, under `/run`, which only root writes, so no
plugin's user can make that folder first. A plugin reads the variable rather than the path. There is no helper on the Mac, where a
plugin runs as the user and reads and deletes the user's files itself.

Each request is one JSON line of at most 64 KiB, and each reply one JSON line, on a connection that
may carry several. A last request without its newline, before the caller closes its side, is
answered too; a line that reaches 64 KiB without one is refused (`bad_request`) and ends the
connection:

| Request | Reply |
| --- | --- |
| `{"verb": "sizes", "path": "/data/state"}` or `{"verb": "sizes", "id": "<id>"}` | `{"ok": true, "path": …, "entries": [{"id", "path", "lossy", "kind", "bytes", "files", "mtime", "dev", "ino", "protected", "other_mount", "too_deep"}]}`: each entry in the folder, or the file itself |
| `{"verb": "holders", "id": "<id>"}` | `{"ok": true, "holders": [{"pid", "uid", "name", "how"}]}`: processes working in the entry (`cwd`) or holding a file in it open (`file`) |
| `{"verb": "remove", "id": "<id>", "expect": "<fingerprint>"}` | `{"ok": true, "removed": {"bytes", "files"}}` |
| `{"verb": "hold", "id": "<id>", "expect": "<fingerprint>"}` | `{"ok": true, "held": {"held_id", "path", "lossy", "bytes", "files", "held_at", "deletes_at"}}`: moved into the holding folder |
| `{"verb": "held"}` | `{"ok": true, "entries": [{"held_id", "path", "lossy", "bytes", "files", "held_at", "deletes_at"}]}`: the plugin's held entries |
| `{"verb": "restore", "held_id": "<held id>", "expect": "<fingerprint>"}` | `{"ok": true, "restored": {"held_id", "path", "bytes", "files"}}`: moved back |
| anything refused | `{"ok": false, "refused": "<code>", "message": "<words for the user>"}` |

- **Who asks.** The helper takes the caller's uid from the kernel (`SO_PEERCRED`) and finds the
  plugin whose user that is. It checks the grant at every request, so removing access refuses the
  next one (`no_access`).
- **Where.** A path must be absolute and `/data`, `/tmp`, or beneath one of them (`outside`).
  `sizes` lists `/data` and `/tmp` themselves; `remove` and `holders` refuse them (`outside`). The helper resolves it from that folder with `openat2` and `RESOLVE_BENEATH`,
  `RESOLVE_NO_SYMLINKS`, `RESOLVE_NO_MAGICLINKS`, and `RESOLVE_NO_XDEV`, so a link on the way
  (`link`) or another mount (`other_mount`) is refused, and it walks below an entry only through
  folders it opened that way. A link inside a folder is counted and removed as a link, never
  followed.
- **What Prompting Time keeps.** `/data/secrets`, the database with its `-wal`, `-journal`, and
  `-shm` files, the folders of the server's sockets, and the helper's log, by device and inode,
  read again at each request: a hard link to one of them, or a folder holding one, is refused
  (`protected`, "Prompting Time keeps this."), and `sizes` marks them `protected` and lists no
  name in them.
- **Sizes.** `bytes` is the blocks an entry and everything below it use, each hard link once.
  `sizes` takes a `path`, or the `id` of an entry it listed. A path that isn't UTF-8 shows with
  U+FFFD in place of the bytes it can't show, and `lossy: true`: two such entries can look alike,
  and only the `id`, which holds the path exactly, can ask for one again.
- **Depth.** The helper walks at most 256 folders deep below an entry, one level at a time on a
  stack of its own: `sizes` counts no further and marks the entry `too_deep`, and `remove` refuses
  it (`too_deep`), since anyone who can write `/tmp` can make a tree as deep as they like. One
  `sizes` or `remove` runs at a time.
- **Holders.** Process ID, user, and name only, never a command line, which can hold secrets.
  Refused for `/data` and `/tmp` themselves (`outside`) and for what Prompting Time keeps
  (`protected`), so a plugin can't learn what holds the secrets or the database.
- **Remove.** `id` is one `sizes` listed: its device, inode, and path. `expect` is the fingerprint
  of a request of the plugin's that the user confirmed in Prompting Time's dialog (a confirm
  action's `--print` file, then its `--expect`), and that request's text must hold the id as it is,
  whole, not inside a longer id, number, or word; else the helper refuses (`not_confirmed`). An id
  spelled other than as `sizes` gave it, or empty, is refused first (`bad_request`). Each id of a
  confirmed request is used once: a second `remove` of it with that fingerprint is refused
  (`not_confirmed`), whatever the first's result. Prompting Time keeps the last 64 confirmed requests
  in memory, so a request confirmed before it restarted is confirmed again. The helper refuses an
  entry that is no longer the same file (`changed`, list it again) or gone (`gone`), and checks
  the whole tree first: one holding something Prompting Time keeps or another mount is refused
  before anything goes. It then removes depth first, each entry through the folder that holds it,
  checking its device and inode again just before each `unlinkat`, so a path swapped after the
  walk is refused rather than removed. A request refused partway leaves what it already removed
  removed.
- **Hold.** `hold` takes an id and a confirmation as `remove` does, under the same rules (whole,
  used once), checks the entry and the tree below it as `remove` does, and moves it with one
  `renameat2(RENAME_NOREPLACE)` into Prompting Time's holding folder, `/data/held`, root's alone
  (0700), as `/data/held/<plugin>/<YYYY-MM-DD>/<n>/<its name>`, keeping its device and inode. An
  entry on another mount than `/data` is refused (`other_mount`), so a hold is never a copy: on an
  instance whose `/tmp` is a mount of its own, `/tmp`'s entries can only be removed. The helper
  checks the entry's device and inode again just before the rename and after it, and moves back
  what a swap put there (`changed`). `/data/held/index.json` records each held entry: its
  `held_id`, plugin, path, device and inode, bytes, files, and when it was held. A plugin can't
  list, remove, hold, or ask `holders` of anything in the holding folder (`protected`); `sizes` of
  `/data` lists it as `protected`.
- **Held and restore.** `held` lists the plugin's own held entries, with `deletes_at`, when
  Prompting Time deletes each (`held_at` plus 7 days). `restore` takes a `held_id` and a
  confirmation whose text names it, used once, and moves the entry back to its path with
  `RENAME_NOREPLACE`: refused when something is there now (`occupied`) or its folder is gone
  (`gone`). Both need the grant: once the user removes a plugin's access, its held entries stay
  until they expire, and Settings → the plugin → Access says how many there are.
- **Purge.** Prompting Time deletes each entry held 7 days or longer, as it starts and every hour,
  as `remove` deletes: never following a link, checking each file's device and inode just before
  its `unlinkat`. One that fails stays held and is tried again at the next purge.
- **Log.** Every request is one JSON line, root's alone: the time, uid, process ID, plugin, verb,
  the result, and what was removed or why it was refused. For a plugin allowed the helper it also
  holds the `path`, `id`, and `expect` it sent, each cut to 512 characters; for any other caller,
  which any local user can be, only those fixed fields. A `remove`, `hold`, or `restore` the user
  confirmed that did what it asked, and each purge, goes to
  `/data/storage-helper.removals.jsonl`, which nothing else writes; a plugin's other allowed
  requests, and its confirmed requests refused, to
  `/data/storage-helper.jsonl`; and every other refusal to
  `/data/storage-helper.refused.jsonl`. So neither a plugin's own requests nor a flood of refused
  ones can push a removal out. Each moves to `<file>.1`, replacing the one before, past 64 MiB for
  removals, 16 MiB for the other allowed requests, and 4 MiB for refusals.

## State folder

A plugin keeps its state in `$XDG_STATE_HOME/<name>`, by default `~/.local/state/<name>`.
Prompting Time watches that folder and tells the window, and the plugin's page, which files changed;
after a burst of more than 100 files, it says instead that anything may have changed.

## Cache folder

Keep regenerable data in `$XDG_CACHE_HOME/<name>`; it is not backed up. That is anything the plugin
can make again, such as checkouts and the files of finished runs. On the Mac it is `~/.cache/<name>`
unless `XDG_CACHE_HOME` says otherwise. On the cloud instance it is
`/var/cache/prompting-time/plugins/<name>`, outside `/data`, so the hourly snapshots don't capture
it: it stays while the plugin stops and starts, and is gone after the instance is replaced or
restored from a snapshot. Its state folder, under `/data`, is what a snapshot keeps.

## Start command and run lock

- A running start command holds `<state folder>/run.lock/pid`, which holds its process ID in decimal.
- Prompting Time counts the lock as held when that process is alive, its ID is above 1, and its
  command line, as `ps -o command=` prints it, names the start program (the file name of `start[0]`,
  such as `whooper-run`) as a whole word or as a path's last component, as a script's interpreter
  shows it: `/bin/sh /…/bin/whooper-run`. A lock whose process ended, or whose process ID now
  belongs to another program, is stale; the start command should apply the same rule to a lock it
  finds and take a stale one over.
- When Prompting Time opens, installs the plugin, the user chooses Start, or the plugin's page sends
  `start`, it starts the start command unless the lock is held, a needed prerequisite is missing, or `get-settings` fails.
  It does not stop or restart a copy it did not start, such as one started from a terminal. In the
  cloud instance only Prompting Time runs anything as the plugin's user, so a copy holding the lock
  is one that left its process group, and Stop stops it.
- The start command's output goes to `<Application Support>/plugins/<name>.log`, which each start
  empties. The Logs tab shows its last 256 KiB.

## Actions

- Prompting Time runs an action's `command`, then the arguments the caller adds, at most 256 KiB of
  them together. It returns the exit code, the first 8 MiB of stdout, saying whether there was more,
  and the last 1 MiB of stderr.
- An action may run for its manifest's `timeout_seconds`, from 1 to 86400, or with `null` until it
  ends, for work that runs as long as its input needs, such as a backfill; `status`, `pause`,
  `resume`, `get-settings`, and `save-settings`, which Prompting Time waits on, may not be `null`.
  While such an action runs, an install of the plugin is refused rather than wait for it.
  Without it, `status`,
  `pause`, `resume`, `get-settings`, and `save-settings` may run 2 minutes, and every other action
  6 hours, a guard against a hang rather than a bound on real work. Prompting Time kills the
  action's process group with SIGKILL once its time is up, and the caller gets "<action> took
  longer than N s and was stopped". A child the action starts in a process group or session of its
  own keeps running, in the cloud instance until the plugin stops or neither its start command nor
  any of its actions runs. Declare `timeout_seconds` for an action whose bound you know, such as 120 for a
  read of the state folder, so a hang releases the plugin sooner: an install waits for the actions
  that run.
- A refusal is a nonzero exit with the reason on stderr, which the user sees.
- An action may report the step it is on, such as `Committing fix 2 of 4`. Prompting Time sets
  `PROMPTING_TIME_PROGRESS` to the path of a file that does not exist yet, in a folder of the
  action's own that Prompting Time removes, with everything in it, when the action ends. The action
  may write that file, and write it again for each step, with one short line of UTF-8 text. Write
  it atomically, so Prompting Time never reads half a line: write a temporary file in the same
  folder, then rename it over the file, as in
  `printf '%s\n' "$step" > "$PROMPTING_TIME_PROGRESS.tmp" && mv "$PROMPTING_TIME_PROGRESS.tmp" "$PROMPTING_TIME_PROGRESS"`.
  Prompting Time reads the file each time the system reports a change in that folder, and every
  250 ms besides, while the action runs, and keeps its first line, trimmed and cut to 200
  characters. The file holds only the latest step, so a step replaced before Prompting Time reads
  it never shows: on a Mac, steps 20 ms apart were all read in testing, while steps a few
  milliseconds apart were often skipped. While the confirmed run (`--expect`) of a confirm action
  goes on in the background, a notice names the plugin, the action, and its latest step, until the
  run ends; while a bulk confirmation runs its items one after another, it shows the running
  item's title and latest step. Other callers ignore it, and a preview (`--print`) gets the
  variable too.

### Action names

Some names have a meaning of their own. Each is optional, and Prompting Time refuses a manifest
that marks one `confirm`.

| Name | Prompting Time runs it | It should |
| --- | --- | --- |
| `status` | with no arguments, whenever the plugin's files or process change, at most every 2 seconds | print JSON: format 2 when the manifest has a `status` key |
| `round` | for Poll now | run a round of the plugin's work now |
| `pause`, `resume` | for Pause and Resume, offered only when both exist; Resume while `status` says `"paused": true` | pause and resume the plugin's scheduled work |
| `get-settings` | for the Settings tab, and to decide which prerequisites with `only_when` are needed | print the settings as one JSON object |
| `save-settings` | with the settings to change as one JSON object argument, from the Settings tab | check and save them, or refuse with a nonzero exit and the reason on stderr |

The Settings tab can edit settings only when both `get-settings` and `save-settings` exist. It
does not run `save-settings` with a number outside the range of the settings schema's `minimum`,
`exclusiveMinimum`, `maximum`, and `exclusiveMaximum`, in draft 2020-12's numeric form, and leaves
every other check to `save-settings`. A manifest with a prerequisite's `only_when` must have
`get-settings`.

### Row actions and `--item`

An action that the manifest's `status.item_actions` names takes `--item <id>` after its fixed
arguments, naming one item of the `status` output. Prompting Time passes it as two ordinary
arguments, so a confirm action still gets `--print` or `--expect` after them. A blocker's `action`
runs with no extra arguments.

### Confirm actions

An action with `"confirm": true` runs only after the user confirms what it will do:

1. Prompting Time runs it with `--print` last. With `--print` it must change nothing outside this
   Mac, save the request it would run in a file inside the state folder, name that file by its
   absolute path in its output (the path ends at the next whitespace, so it cannot hold a space),
   and print `fingerprint: <hex>`, the file's SHA-256 in lowercase, on its last line. The file must be
   UTF-8 and at most 1 MiB. Prompting Time shows its text in the confirmation.
2. Once the user confirms, Prompting Time runs it again with the same arguments and `--expect <hex>`,
   the fingerprint the user confirmed, as two arguments. The action must refuse to act when the
   request it would run now has another fingerprint, and exit 13 when it does: the confirmation
   then opens again on the new request and asks again. The confirmation closes as the user
   confirms, so this run goes on in the background; any other failure shows a notice with the
   plugin's title, the action's title, and the last line of stderr (else of stdout). A refusal at
   `--print` shows the exit code and stderr in the confirmation.

Only Prompting Time's confirmation may run `--expect`, so the action must refuse it unless its
parent process is Prompting Time, which starts every action as its own child; a `bin/<name>` script
must therefore `exec` the plugin's binary rather than run it as a child of its own. On a Mac the
parent's code signature must be valid and satisfy `identifier "com.promptingtime.desktop" and anchor
trusted`, which only a Prompting Time signed with a certificate the Mac trusts for code signing does
(an ad hoc signature does not); on the cloud instance the parent is the server, root's process from
`/usr/local/bin/prompting-time-server`. An agent that runs the action from its shell is then refused
even when nothing marks it as an agent. Prompting Time runs `--expect` only from its confirmation:
the app has no command-line mode that runs actions, and a plugin's page can't send a fingerprint.

For a bulk action on several items, Prompting Time previews each item in turn, shows one
confirmation for all of them, and then runs each with its own `--expect`. A later preview may
replace the file an earlier one saved, so the `--expect` check must compare the request the action
would run now, not the saved file.

Prompting Time adds `--print` and `--expect` itself and refuses a request whose arguments hold
`--print`, `--expect`, `--print=…`, `--expect=…`, or `--`, which would make the action read the
flags after it as plain arguments, from a page, a row's item ID, or anything else. The action should accept those flags only spelled out in full, not abbreviated, so no other
argument can stand for them. Prompting Time can't tell which of an action's options take a value, so
an action whose option takes values that start with `-`, such as a message, must refuse `--print` or
`--expect` as that value: arguments that end with the option would otherwise make the confirmation's
flag the option's value, and the action would run unconfirmed.

## Where jobs run

A plugin that can run jobs on an eevee provider, such as a cloud sandbox, declares them in the
manifest's `execution` key, so Prompting Time's Settings screen (⌘,) lists them under the plugin's
title and writes the plugin's table in eevee's config, `~/.config/eevee/config.toml`:

```json
"execution": {
  "section": "golem",
  "jobs": [{ "key": "draft_calls", "label": "Draft calls" }, { "key": "chats", "label": "Chats", "local_only": true }],
  "settings": [{ "key": "calls_image", "label": "Image for draft calls" }]
}
```

`section` is the table the plugin reads; it can't be `providers` or `default`, which are eevee's
own, or `prompting-time`, which is Prompting Time's. A plugin whose `section` an earlier plugin
already claims shows no jobs of its own: the screen notes that it uses the same section and that
its jobs are listed under the other plugin. Each job is a key in it whose value names `local` or a
provider, which the screen lets the user choose among `local`, the installed providers, and those
the config file sets up by hand with a `[providers.<name>] command`; a `local_only` job shows as
local and can't change. A job the plugin's table leaves unset follows the table's own `default`,
then the top-level `default`; the screen sets both, the table's as "Default for <title>" when the
plugin has a job that can change. Each setting is a text key in the same
table, such as an image. Saving keeps the config's comments and every key the screen doesn't show,
and the plugin reads the config itself when a job starts, refusing a provider the config has no
`[providers.<name>]` table for.

## Page

The manifest's `page.entry` is an HTML file in a folder of its own, such as `page/dist/index.html`.
Prompting Time serves the files of that folder, each up to 64 MiB, at `pt-plugin://<name>/…` to a
frame sandboxed to scripts and forms' submit events, under a Content Security Policy that allows the
page's own files, inline styles, data URLs, compiling WebAssembly (`'wasm-unsafe-eval'`, which still
evaluates no string as JavaScript), and Web Workers started from a `blob:` URL the page makes, and no
fetches and no form submissions (`form-action 'none'`), so a form's submit handler runs and must call
`preventDefault`. HTML files load only at the address Prompting Time
gives the frame, which carries a token in its query (`?pt=…`), so a page can reload itself but
cannot load another plugin's page, and another of its own HTML files loads only with the same
query. SVG files run no script, also when opened as a document. Build the page as one HTML file with relative asset paths (Vite's `base: "./"`). The page speaks page protocol 2, which the README's Page messages describe:
each call holds at most 64 arguments of at most 64 KiB together (a call past either gets an error
naming the limit, and nothing runs), at most 16 of a page's calls run at once while up to 64 more
wait and run oldest first as running calls end (a call past those gets an error naming both limits,
and the queued calls never run once the page goes away or loads again, and a page that loads again
hears no answer to what its last load asked), and a call whose output
passes 8 MiB gets an error instead of a cut-off part.

The frame's origin is opaque, so WebKit refuses a worker from the page's own `pt-plugin:` files, and
the policy allows no `data:` worker: start one from a `blob:` URL the page made. Build the worker
into one file the page holds as text, as Vite's `?worker&inline` does. A worker keeps the page's
policy, so it fetches nothing either; it can load the page's other files with `importScripts` or `import()`, but in a module
worker a static `import` of another file fails.

Prompting Time's window keeps a page file whose name carries a hash of its content, as Vite names
what it builds (`assets/<name>-<8 letters, digits, - or _>.<extension>`, such as
`assets/index-B7NvPNne.js`, though not a hash of lowercase letters alone, which could be a word), for
as long as the window runs. It takes every other file, the HTML entry included, from the plugin each
time the page loads it. So a new build shows at the page's next load, through the entry that names
its new files: never rewrite a hashed file in place under the same name.

Prompting Time keeps the 3 pages the user opened last loaded. Switching to another plugin, a chat,
or Settings hides a page instead of closing it, and switching back shows it as it was, without
loading it again; opening an item or the plugin's row still sends `open` with that route. A hidden
page keeps running: its calls are answered and it gets `theme`. The `changed` notices that come
while it hides wait, and reach it as one `changed` when it shows again, listing every file that
changed, or `null` for more than 100 files or an unknown set, so a hidden page doesn't read its
files again at every change. Past 3, the page shown longest ago closes. A page also closes when its
plugin is updated or installed again, and loads the new build the next time it shows.

### Reads that grow

An action's output past 8 MiB never reaches the page: the call gets an error saying the output was
larger than 8 MiB (`truncated: true`), with none of it. A read whose output grows with the plugin's
history, such as a chat's transcript or a list of runs, should read a window of it instead. Prompting
Time doesn't enforce it, but recommends this convention:

- A chat read takes `chat-read <chat> [--limit N] [--before <seq>] [--after <seq>]`, as eevee-chat's
  `actions::read_window` reads it, and prints the chat with `items` holding only the window's, oldest
  first and newest last, plus `first_seq`, `has_older`, `has_newer`, and `total`. An item's `seq` is
  its place in the chat, from 0, and stays as the item changes, so `items[i]` is seq `first_seq + i`,
  and `total` is how many items the chat has. eevee-chat reads 80 items when `--limit` is absent,
  and at most 500. With neither flag it prints the newest N; with
  `--before <seq>`, the N just before that item, for scrolling up (pass `first_seq` while
  `has_older`); with `--after <seq>`, the oldest N after it, for what came since the page last read
  (`has_newer` when more follow). On a `changed`, the page reads the newest window again, and each
  older one it holds by its `--before`, and replaces the items it holds that have the same seqs, since a streaming message or an answered
  approval changes in place.
- A list takes `--limit N [--cursor <cursor>]` and prints `{"items": [...], "next_cursor": "<cursor>"}`,
  with `next_cursor` null after the last item. The page passes the cursor back unread.
- A page runs one read of the same action and arguments at a time: a `changed` that comes while that
  read runs waits for it and starts one more read after it, rather than another at once, so ten
  notices during one read cost two reads. `solid-ditto/plugin-page`'s `createReader` does this for
  a page's read actions from solid-ditto 0.18.0, which Prompting Time and its plugins take together
  (AGENTS.md); a page on an older Ditto keeps the same rule itself.

The frame cannot open links itself. A page that links out, such as to a pull request, lists the
origins it links to in `page.open_urls` and sends `open_url {id, url}`. Prompting Time opens the URL
in the user's browser only when it is https and its origin is exactly one listed:
`"open_urls": ["https://github.com"]` allows `https://github.com/org/repo/pull/7` and refuses
`http://github.com/…`, `https://gist.github.com/…`, and `https://github.com.example/…`. Write each
origin as a browser does: lowercase, no path or trailing slash, and no port 443. The page gets
`result` with `json: null` once the URL is handed to the browser, or `error` with the reason.

A page that shows images or PDFs from the plugin's state folder can let the user open one in the
Mac's default app for it, such as Preview, to zoom or print it. The manifest lists the folders in
`page.open_files`, relative to the state folder, and the page sends `open_file {id, path}` with the
file's absolute path. With `"open_files": ["runs"]` and the state folder
`~/.local/state/whooper`, Prompting Time opens `~/.local/state/whooper/runs/r1/description/1.png`
and refuses `~/.local/state/whooper/config.toml`, `~/.local/state/whooper/runs/r1/x.command`, and a
`runs/r1/a.png` that is a symlink to a file outside `runs`. It resolves symlinks in both the path
and the folders before comparing them, opens only regular files, and only those ending in .png,
.jpg, .jpeg, .gif, .webp, .avif, .heic, .tif, .tiff, .bmp, or .pdf, in any case, because opening
another kind could run it, as a .command file runs in Terminal. SVG is left out: its default app is
often a browser, which runs an SVG's scripts. The page gets `result` with `json: null` once macOS
has the file, or `error` with the reason. A Prompting Time from before `open_file` drops the
message without an answer, so a page should stop waiting after a few seconds.

A page can ask Prompting Time to start its plugin's start command, such as from a Start button it
shows when an action fails because the start command is not running, so Prompting Time stays the one
that starts and stops it. The page sends `start {id}`, which names no plugin and no command:
Prompting Time starts only the page's own plugin's start command, under the rules of
[Start command and run lock](#start-command-and-run-lock), as the user's Start does, and does
nothing while it runs. The page gets `result` with `json: null` once it runs, whether Prompting Time
started it now or before or another copy holds the lock, or `error` with why it did not start, such
as `Prompting Time did not start Whooper: Missing gh.` A `result` says the process started, not that
it took its run lock yet, so a page that next runs an action that needs the lock should retry that
action for a few seconds. Send `start` only when the user asks for it, since it also starts a plugin
the user stopped. A Prompting Time from before `start` drops the message without an answer, so a
page should stop waiting after a few seconds.

Prompting Time shows light or dark, as the user chose in Appearance or as macOS is. Once the page
sends `ready`, and again each time that changes, the page gets `theme {mode}`, where `mode` is
`"light"` or `"dark"`. A page that uses `solid-ditto` passes `mode` to its `applyTheme`,
which sets `data-theme` on the page's root element; the package's CSS reads it, and follows the
system's light or dark setting until the first `theme` arrives. A page ignores a message type it
does not know, so Prompting Time can add types like `theme` within protocol 2 without breaking
older pages.

## Writing a plugin in Rust

The crate `prompting-time-plugin`, in this repository's `crates/prompting-time-plugin`, holds the
plugin side of this contract, so a Rust plugin need not write its own. Prompting Time applies its
run lock rule too, so both sides share one definition. It blocks and starts no async runtime. What
a plugin needs from the operating system besides, such as its state folder, stopping on a signal,
and writing a file whole, comes from `eevee-os` in [rust-eevee](https://github.com/mattliu-mygit/rust-eevee),
which the crate builds on.

- `eevee_os::dirs::state_dir(name, None)` finds the state folder as [State folder](#state-folder)
  says, and fails rather than guess when `HOME` is unset.
- `confirm::parse` takes `--print` or `--expect <hex>` off the end of the action's arguments, where
  Prompting Time adds it, and refuses arguments that end otherwise or hold either flag elsewhere,
  so the rules in [Confirm actions](#confirm-actions) hold whatever the action's options take.
  The action parses what is left.
- `confirm::confirm` saves the request in a file of the state folder, making its folders, and
  prints its path and fingerprint for `--print`; it refuses a path Prompting Time couldn't read
  back, such as one holding whitespace. For `--expect` it refuses in a process an agent started,
  which eevee-chat marks with `EEVEE_CHAT_AGENT`, since only the user confirms; refuses with
  `Refusal::NotFromPromptingTime` when the parent process isn't Prompting Time, checked as
  [Confirm actions](#confirm-actions) says; and refuses a changed request with `Refusal::Changed`,
  on which the action exits with `confirm::CHANGED_EXIT` (13). A plugin's own tests, which run
  `--expect` themselves, set `PROMPTING_TIME_PLUGIN_TEST_CONFIRM=1` (`confirm::TEST_CONFIRM_VAR`)
  to skip the parent check; only a debug build reads it, so install a plugin from a release build.
- `run_lock::take(&state, RUN_LOCK, program, fill)`, eevee-os's run lock, takes `run.lock` for the
  start command, takes a stale one over by the rule in
  [Start command and run lock](#start-command-and-run-lock), and releases it when dropped. Two
  copies that start together on one stale lock leave one holder: each makes or takes over the lock
  while holding a lock on `<state folder>/locks`.
- `progress::report` writes the action's step to `PROMPTING_TIME_PROGRESS`, whole.
- `status::Status` is status format 2; it keeps the first 50 items, sets `truncated`, and writes
  `"paused": true` only when paused.
- `settings::Schema` is `get-settings` and `save-settings` over `<state folder>/settings.toml`,
  checked against the settings schema the manifest names: `read` gives the file's values over the
  schema's `default`s, a table's members over its own properties' however deep (a table the file
  leaves out is filled only when its defaults give every member it requires), and `save` sets only
  the keys it is given, merging a table's change with its other members and removing a key given
  null, so it takes its default again, keeping the file's comments,
  without losing a change another save made at the same time. Both refuse what the schema
  refuses, and what the plugin's own check (`with_check`) refuses; that check may also tidy a
  value, such as trim a path. The first save writes the plugin's header comment at the top of a
  file only its owner reads.
- `schemas::MANIFEST` and `schemas::STATUS_V2` are this folder's schemas, for a plugin's tests.

It reads the schemas from this folder, so depend on it through git, pinned to a commit:

```toml
prompting-time-plugin = { git = "https://github.com/mattliu-mygit/prompting-time", rev = "<commit>" }
```
