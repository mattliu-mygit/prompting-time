# Example config

Scrubbed examples of the files a person writes for Prompting Time, each read by the code that
reads the real file, in the tests, so they change when the formats do. Copy one and replace the
`example` names with your own.

| File | What it configures | Where it goes |
| --- | --- | --- |
| [`config.example.json`](config.example.json) | The Mac app's AI, each CLI's model, how long archived worktrees stay, and where the cloud instance is | `~/Library/Application Support/com.promptingtime.desktop/config.json` |
| [`plugin/prompting-time-plugin.json`](plugin/prompting-time-plugin.json) | A plugin's manifest, for plugin authors: its commands, page, status groups, needs, and the jobs Settings → Execution lists | the top of the plugin's folder |
| [`plugin/schemas/settings.json`](plugin/schemas/settings.json) | The plugin's settings schema, which Settings → the plugin draws its form from | where the manifest's `settings` points |
| [`plugin-record.example.json`](plugin-record.example.json) | Prompting Time's record of one installed plugin: where it came from, where its files are, its user, and what you allowed it. Prompting Time writes it; don't write one yourself (below) | `<plugins folder>/<name>.json` |
| [`cloud-server.env.example`](cloud-server.env.example) | The variables `prompting-time-server` reads: its secrets, the Slack bot, and the paths the image sets | the cloud instance's Forge secrets and `deploy/Dockerfile` |
| [`../deploy/sandbox.args`](../deploy/sandbox.args) | The cloud sandbox's tag, port, data folder, secrets, and egress hosts | as it is |
| [`../deploy/sandbox.private.args.example`](../deploy/sandbox.private.args.example) | Egress hosts of your own, kept out of the repository | `deploy/sandbox.private.args` |
| [`../deploy/slack-manifest.yaml`](../deploy/slack-manifest.yaml) | The Slack app the cloud's bot runs as | pasted into Slack's "From an app manifest" |

eevee's own files, which Prompting Time reads too (`~/.config/eevee/config.toml`, which Settings →
Execution edits, and the environment files under `~/.config/eevee/environments/` that "Sync
environment files" sends to the cloud), have their examples in
[rust-eevee's `examples/`](https://github.com/mattliu-mygit/rust-eevee/tree/master/examples).

JSON holds no comments, so the JSON files' keys are explained here.

## config.json

Prompting Time reads it when it starts, so quit and reopen it after an edit. Every key may be left
out; a missing file is all defaults.

| Key | What it does | Default |
| --- | --- | --- |
| `ai` | The AI automatic routing sends every turn to while it is available: `"codex"`, `"claude"`, `"devin"`, or `"auto"`. | `"auto"`: keep the current provider and balance usage |
| `agents.<cli>.model` | The model that CLI runs: `devin acp --model`, `claude --model`, `codex app-server -c model=`. Devin's names carry their effort (`devin models` lists them). | the CLI's own default |
| `archivedWorktreeDays` | Days an archived chat keeps its app-owned worktree. | `30` |
| `cloud.tag` | The tag of the CoreWeave sandbox the cloud instance runs in, which the Mac looks up. Settings' Set Up Cloud… writes it, or `url`, and the Mac connects from its next start. | no cloud: the Mac lists only its own chats |
| `cloud.url` | The cloud instance's WebSocket, such as `ws://127.0.0.1:8443/ws` for one on this Mac; wins over `tag`. | none |
| `cloud.defaultImage` | The image the cloud instance's proposed environment files start from. | the cloud instance's own image |
| `cloud.imagesByOwner` | The image for a repo owner's proposed files, by owner, before `defaultImage`. | none |

## The plugin manifest

`docs/prompting-time-plugin.schema.json` describes every key; `docs/plugin-contract.md` says what
Prompting Time expects of the commands it names. The example shows every optional key:
`prerequisites[].only_when` (a program needed only for some settings, which needs a `get-settings`
action), `page.open_urls` and `page.open_files`, `status` (status format 2's groups and the
actions an item's row offers), `needs` (`machine_storage` or `forge_key`, asked for on install;
empty when left out), `execution` (the plugin's table in eevee's config, its jobs and text
settings), and an action's `timeout_seconds` (120 seconds for `status`, `pause`, `resume`,
`get-settings`, and `save-settings`, 6 hours for the rest, when left out).

A real plugin also ships the files the manifest names, which the example leaves out: the
executables `bin/example-plugin` (the start command and every action's) and the page,
`page/dist/index.html`.

## The plugin record

Prompting Time writes `<plugins folder>/<name>.json` when it installs plugin `<name>`, and rewrites
it when you allow or take back one of the plugin's needs in Settings → the plugin → Access, and
when the plugin uses `machine_storage`. The plugins folder is
`~/Library/Application Support/com.promptingtime.desktop/plugins` on the Mac and `/data/plugins` on
the cloud instance. The example is a cloud instance's record of a release install.

**Don't write a record yourself.** Prompting Time reads every record in the plugins folder when it
starts and runs the plugin it names, with the needs its `grants` allow. A hand-written record gives a
plugin those needs without the dialog that asks you on install. Install it with "Add plugin…"
instead.

| Key | What it is |
| --- | --- |
| `source.kind` | How the plugin was installed: `release` (an archive downloaded over HTTPS), `archive` (an archive file on the Mac), or `folder` (a folder run in place, for developing a plugin). |
| `source.url`, `source.sha256` | For `release`: the archive's URL and the SHA-256 Prompting Time checked it against, in lowercase hex. |
| `source.path`, `source.sha256` | For `archive`: the archive's path and SHA-256. For `folder`: the folder's path, as you gave it, and no SHA-256. |
| `folder` | Where the plugin's files are: `<plugins folder>/<name>` for `release` and `archive`, the folder itself for `folder`. |
| `uid` | The uid of the plugin's own user, on the cloud instance only, from 20001 up. A reinstall keeps it. Left out on the Mac, where plugins run as you. |
| `grants[].need` | A need from the plugin's manifest you allowed: `machine_storage` or `forge_key`. |
| `grants[].origin` | Where the plugin came from when you allowed it. For a release, the site and the first two folders of the URL, such as `https://github.com/example-org/example-plugin`, so each version from that repository keeps the grant; `an archive` for an archive; `the folder <path>` for a folder. A grant counts only while the plugin still comes from this origin and its manifest still asks for the need. |
| `grants[].grantedAt` | When you allowed it, in milliseconds since 1970. |
| `grants[].lastUsed` | When the plugin last used it, in milliseconds since 1970, to the minute, or `null`. Only `machine_storage` sets it. |

A record Prompting Time can't read shows its plugin in the list with the reason, and none of the
plugin's commands run until you install it again.
