# Prompting Time

## Checks before pushing

Run these from the repository root; pnpm is not on PATH, so the frontend tools run from
`node_modules/.bin`. The Rust tests run in parallel: each test owns its store and processes, and a
test that needs a fixed order waits on files or barriers rather than on a timer.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --no-fail-fast
export PATH="$PWD/node_modules/.bin:$PATH"
vitest run
tsc -b
tsc --project tests/browser/tsconfig.json
eslint . --max-warnings=0 --ignore-pattern '.agents/**'
vite build
(cd tools/pt-cloud && npx vitest run && npx tsc --noEmit && npm run --silent build)   # pt-cloud, its own workspace package
bash scripts/privacy-scan.test.sh
bash scripts/privacy-scan.sh
node scripts/check-browser.js   # the browser checks in the installed Google Chrome
```

## Child processes

Every child process, tests' included, starts under eevee-os's spawn lock, which eevee takes for
the agents it starts in the same process: std's `Command` through `eevee_os::spawn::Spawn`
(`spawn_locked`, `output_locked`, `status_locked`), tokio's through
`prompting_time_core::spawn::TokioSpawn`, the same three. Otherwise, on macOS, a child started at
the same moment can inherit another's pipes and keep its reader waiting until it exits.
`clippy.toml` refuses std's and tokio's own `spawn`, `output`, and `status`.

## Taking a new eevee or Ditto

Prompting Time and the plugins move to the same eevee commit and Ditto version in one pass.

- **eevee:** set the one rev on every eevee crate (`eevee`, `eevee-sandbox`, `eevee-env` in the
  core, api, server, and app crates, `eevee-os` in the plugin and server crates) and on
  `deploy/Dockerfile`'s `EEVEE_REV`, then `cargo update -p eevee -p eevee-sandbox -p eevee-env -p eevee-os`. Read
  `git log --oneline <old>..<new>` in rust-eevee: a subject with `!` says what to change.
- **Ditto:** set `solid-ditto` in `package.json`, and update `pnpm-lock.yaml` with the pnpm that
  `packageManager` names (`npx pnpm@<version> install`). A release younger than a week goes in
  `pnpm-workspace.yaml`'s `minimumReleaseAgeExclude`. The page protocol, which `pageHost.ts`
  speaks, comes from `solid-ditto/plugin-page`; read the release commits' breaking changes.
- Run the checks above.

## README screenshots

`scripts/readme-screenshots.js` retakes `docs/images/prompting-time-*-{light,dark}.png` in the
installed Google Chrome from the browser fixture's `?agents=readme` scenario, in which a Wooper
checkout's own fake host answers Wooper and its built page draws the review. Build that page first
(`npm ci && npm run build` in its `page/`), then run
`WOOPER=<Wooper checkout> node scripts/readme-screenshots.js` and look at each image before
committing it.

## Install a new build on Matt's Mac

The installed app is `~/Applications/Prompting Time.app` (not `/Applications`). pnpm is not on
PATH, so run Tauri from `node_modules/.bin` and replace its `pnpm build` step:

```sh
cd ~/repos/prompting-time   # at the commit to install, node_modules matching pnpm-lock.yaml
PATH="$PWD/node_modules/.bin:$PATH" tauri build --bundles app \
  --config '{"build":{"beforeBuildCommand":"tsc -b && vite build && npm --prefix tools/pt-cloud run build"}}'
ts=$(date +%Y%m%d-%H%M%S)
AS="$HOME/Library/Application Support/com.promptingtime.desktop"
# Before a build that adds a migration, back up the database (sqlite3 .backup is safe while the app runs).
sqlite3 "$AS/prompting-time.sqlite3" ".backup '$AS/prompting-time.sqlite3.bak-$ts'"
mv "$HOME/Applications/Prompting Time.app/Contents" "$HOME/Applications/old-prompting-time/Contents-$ts"
ditto "target/release/bundle/macos/Prompting Time.app/Contents" "$HOME/Applications/Prompting Time.app/Contents"
codesign -f -s "Local Code Signing" --deep "$HOME/Applications/Prompting Time.app"
codesign -dv "$HOME/Applications/Prompting Time.app" 2>&1 | grep -x 'Identifier=com.promptingtime.desktop'
codesign -v -R='identifier "com.promptingtime.desktop" and anchor trusted' "$HOME/Applications/Prompting Time.app"
```

Plugins run a confirmed action (`--expect`) only when its parent process is Prompting Time signed
as `com.promptingtime.desktop` with a certificate this Mac trusts (`prompting-time-plugin`'s
`confirm`), so the build is signed with the "Local Code Signing" identity; the two checks after
it show the identifier and that plugins will accept it. Signing asks for Matt's login password.
`tauri build` leaves the app signed ad hoc, which runs but whose confirmed actions every plugin
refuses.

The running app keeps the old build until Matt quits and reopens it. Quitting stops the plugins it
started (Wooper's round and reviews included); reopening starts them again and runs new migrations.
