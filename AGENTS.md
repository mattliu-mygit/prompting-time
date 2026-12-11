# Prompting Time

## Install a new build on Matt's Mac

The installed app is `~/Applications/Prompting Time.app` (not `/Applications`). pnpm is not on
PATH, so run Tauri from `node_modules/.bin` and replace its `pnpm build` step:

```sh
cd ~/repos/prompting-time   # at the commit to install, node_modules matching pnpm-lock.yaml
PATH="$PWD/node_modules/.bin:$PATH" tauri build --bundles app \
  --config '{"build":{"beforeBuildCommand":"tsc -b && vite build"}}'
ts=$(date +%Y%m%d-%H%M%S)
AS="$HOME/Library/Application Support/com.promptingtime.desktop"
# Before a build that adds a migration, back up the database (sqlite3 .backup is safe while the app runs).
sqlite3 "$AS/prompting-time.sqlite3" ".backup '$AS/prompting-time.sqlite3.bak-$ts'"
mv "$HOME/Applications/Prompting Time.app/Contents" "$HOME/Applications/old-prompting-time/Contents-$ts"
ditto "target/release/bundle/macos/Prompting Time.app/Contents" "$HOME/Applications/Prompting Time.app/Contents"
```

The running app keeps the old build until Matt quits and reopens it. Quitting stops the plugins it
started (Whooper's round and reviews included); reopening starts them again and runs new migrations.
