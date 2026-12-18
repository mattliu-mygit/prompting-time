# eevee plan 5: Prompting Time's chats on eevee, and its providers Settings screen

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prompting Time's chats run their agents through eevee with no change in behavior, and a Settings screen (⌘, from the app menu) installs providers, checks them, stores a provider's key, and picks where each product's jobs run, editing `~/.config/eevee/config.toml`.

**Architecture:** A tokio bridge in prompting-time-core implements the existing `ProviderAdapter` trait on `eevee::Session` (blocking calls on dedicated threads; `eevee::Event`s mapped onto `ProviderEvent`s exactly), replacing `providers/{claude,codex,devin}.rs`' process and protocol code; the conversation runtime is untouched. The `eevee-sandbox` crate gains config writing that keeps the file's comments, and a reader for installed providers' manifests. Prompting Time's core gains an `execution` module that installs a provider archive with the plugin installer's download, checksum, and unpack steps, runs a provider's one-shot `check` and `set-key`, and reads and writes the config. Tauri commands expose these, and a new Settings screen draws them, with the settings search.

**Tech Stack:** Rust (prompting-time-core, src-tauri, tokio, `toml_edit`), `eevee`, `eevee-sandbox`, SolidJS, `solid-ditto` 0.7.0, vitest.

**Specs:** `~/repos/rust-eevee/docs/superpowers/specs/2026-12-17-eevee-agent-layer-design.md`; `docs/superpowers/specs/2026-12-16-execution-providers-design.md` (Configuration, Secrets). Depends on eevee plans 1 and 2, and on the settings-search plan's Task 4 (Prompting Time on `solid-ditto` 0.7.0). Replaces `2026-12-16-execution-providers-4-prompting-time.md`.

## Global Constraints

- Work in a Prompting Time worktree `~/repos/prompting-time-eevee` on branch `eevee` off `main`; the installed app is untouched until the owner installs a build.
- Chats keep today's behavior: every existing provider, runtime, and frontend test passes unchanged after Task 1.
- The jobs the screen lists, with their config keys and labels: Whooper `review` "Reviews", `ask` "Asks", `swarm` "Swarms"; Golem `draft_calls` "Draft calls", `judge_calls` "Judge calls", `tool_calls` "Tool-using calls"; Prompting Time `chats` "Chats". Whooper's Asks and Swarms and Prompting Time's Chats show "Local only for now" and can't be changed.
- Golem's image settings appear under Golem: `calls_image` "Image for draft and judge calls", `tools_image` "Image for tool-using calls".
- A provider's key is entered in a password field, sent once to `<provider> set-key` on its stdin, and never stored by Prompting Time, written to its logs, or shown again; the field clears after saving.
- Saving the config keeps its comments and any keys the screen doesn't know.
- Installing a provider follows the plugin installer's rules: an archive URL or file with its SHA-256, refused on mismatch, unpacked into a staging folder and moved into place, refusing a manifest whose `contract_versions` don't include 1.
- Settings search: the screen builds a `SettingField` tree of its fields and filters it with `searchSettingFields`, with the same texts as the plugin settings form.

## Review Focus

- A config file the owner edited by hand, with comments and an unknown `[whooper] foo = 1`: saving one job keeps both. Test in Task 2.
- A provider whose `check` hangs: the screen shows "didn't answer within 60 seconds", the limit eevee's contract gives `check`, and stays usable. Test in Task 3.
- Setting a key for a provider whose `set-key` exits nonzero: the screen shows the provider's stderr line, and the key isn't in it. Test in Task 3.
- Setting a key for a provider whose `[providers.<name>]` table names another program than the installed one: the key goes only to the table's program, the one jobs run, as Check runs it. Test in Task 3.
- Installing a provider whose table names a program set by hand outside its folder: the command stays, and the provider's row says "The config file runs a different program for this provider." Test in Task 3.
- A job set to a provider that's later uninstalled: the screen shows the job's value with "not installed", and Golem or Whooper refuse the job naming the provider (eevee plans 3 and 4 already refuse unknown providers). Test in Task 4.
- Installing a provider over an installed one of the same name: replaced atomically; a failed install leaves the old one. Test in Task 3.

---

### Task 1: Chats through eevee

**Files:**
- Create: `crates/prompting-time-core/src/providers/eevee_bridge.rs` (implements `ProviderAdapter` for Claude, Codex, and Devin on `eevee::Session`: `health`, `start_session`, `resume_session`, `start_turn`, `steer`, `respond`, `interrupt`, `shutdown`; each session's blocking calls run on a thread of its own, and a tokio channel carries the mapped events)
- Modify: `crates/prompting-time-core/src/providers/mod.rs` (`discover_provider` builds bridge adapters), `crates/prompting-time-core/Cargo.toml` (`eevee`, `eevee-sandbox` path dependencies on `~/repos/rust-eevee`)
- Delete once the tests pass: the process and protocol code in `providers/claude.rs`, `codex.rs`, `codex_children.rs`, `codex_operations.rs`, `devin.rs`, `process.rs`, `command.rs` that eevee now owns; keep what the runtime uses that isn't about running a CLI (context budget, thinking configuration).
- Test: the existing provider and runtime tests, unchanged except imports

**Interfaces:**
- Consumes: `eevee::{Session, Turn, Event, Answer, RunSpec, Agent, Profile, Level}`. Prompting Time's permission modes map per CLI so each chat keeps today's behavior: Claude and Devin chats `Level::Ask` (default) and `Level::Auto`; Codex chats, which today run `on-request` with `workspace-write`, `Level::Auto`; with `settings: Settings::None` (its chats run `--setting-sources=` with an empty MCP config).
- Mapping: each `eevee::Event` becomes the `ProviderEvent` the old adapter emitted for the same CLI message: `MessageDelta` → `AssistantMessageDelta`, `Message` → `AssistantMessage`, `ToolStep` → `ToolActivity` or `NativeItemActivity`, `SubAgent` → `SubAgentActivity` or `ChildAgentActivity`, `ApprovalRequested` → `ApprovalRequested`, `QuestionAsked` → `UserInputRequested`, `Compacted` → `Compaction`, `TurnStarted` → `TurnStarted`, `TurnEnded` → `TurnCompleted` or `Interrupted`, `Raw` → `Unrecognized`. Where the old adapter emitted a detail eevee's events lack (mutation evidence, native child identity), add it to eevee's event model in `~/repos/rust-eevee` (schema and tests, committed there) rather than special-casing a CLI.

- [ ] **Step 1:** Record the baseline: `cargo test --workspace --all-features 2>&1 | grep "test result"`.
- [ ] **Step 2:** Implement the bridge and switch `discover_provider` to it; run the provider and runtime tests until every count matches the baseline.
- [ ] **Step 3:** Rust gates (`cargo fmt --all --check && cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo test --workspace --all-features`); commit `refactor(providers): chats run their agents through eevee`.

### Task 2: Config writing and installed providers in `eevee-sandbox`

**Files:**
- Modify: `~/repos/rust-eevee/crates/eevee-sandbox/src/config.rs`, `Cargo.toml` (`toml_edit`)
- Create: `crates/eevee-sandbox/src/installed.rs`
- Test: `crates/eevee-sandbox/tests/config_write.rs`, `tests/installed.rs`

**Interfaces:**
- Produces:
  - `config::Document::load(path: &Path) -> Result<Document, Error>` (missing file: empty), `Document::default_provider(&self) -> Option<String>`, `Document::job(&self, product: &str, job: &str) -> Option<String>`, `Document::set_default(&mut self, provider: Option<&str>)`, `Document::set_job(&mut self, product: &str, job: &str, provider: Option<&str>)` (`None` removes the key), `Document::setting(&self, product: &str, key: &str) -> Option<String>`, `Document::set_setting(&mut self, product: &str, key: &str, value: Option<&str>)`, `Document::set_provider_command(&mut self, name: &str, command: &str)`, `Document::save(&self, path: &Path) -> Result<(), Error>` (write to a temporary file in the same folder, then rename).
  - `installed::providers_dir() -> PathBuf` (`$EEVEE_PROVIDERS_HOME`, else `~/.local/share/eevee-sandboxs`), `installed::list(dir: &Path) -> Vec<InstalledProvider>` where `InstalledProvider { name, title, version, contract_versions: Vec<u32>, command: Vec<String> (absolute), options_schema: serde_json::Value, needs_key: bool, folder: PathBuf }`, skipping folders whose `provider.json` doesn't fit `schema/provider-manifest-v1.json`.

- [ ] **Step 1: Write the failing tests:** `saving_one_job_keeps_comments_and_unknown_keys` (a file with a comment line and `[whooper] foo = 1`; `set_job("whooper","review",Some("coreweave"))` then `save`; the comment and `foo` remain, `review = "coreweave"` is added), `clearing_a_job_removes_its_key`, and `list_reads_valid_manifests_and_skips_others`.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test -p eevee-sandbox --test config_write --test installed`
  Expected: FAIL.
- [ ] **Step 3: Implement** with `toml_edit`.
- [ ] **Step 4: Run the workspace tests**
  Run: `cargo test --workspace`
  Expected: PASS.
- [ ] **Step 5: Commit** `feat: write the config keeping comments; list installed providers`.

### Task 3: Prompting Time's core and commands

**Files:**
- Create: `crates/prompting-time-core/src/execution.rs`
- Modify: `crates/prompting-time-core/src/plugins/install.rs` (the download, checksum, and unpack steps callable for a provider archive, without changing plugin behavior), `crates/prompting-time-core/Cargo.toml` (`eevee-sandbox`, as the other repos depend on it), `src-tauri/src/commands.rs`, `src-tauri/src/commands/dto.rs`, `src-tauri/src/commands/conversions.rs`, `src/bridge/types.ts` (regenerated with `PROMPTING_TIME_UPDATE_BINDINGS=1`), `src/bridge/api.ts`
- Test: `crates/prompting-time-core/tests/execution.rs`, `src/bridge/api.test.ts`

**Interfaces:**
- Produces, in `execution`:
  - `ExecutionSettings { default: Option<String>, jobs: Vec<JobSetting>, golem_images: GolemImages, providers: Vec<ProviderEntry> }`, where `JobSetting { product, job, label, provider: Option<String>, editable: bool }`, `GolemImages { calls_image: Option<String>, tools_image: Option<String> }`, `ProviderEntry { name, title, version, needs_key, installed: bool }` (a provider named in the config but not installed has `installed: false`).
  - `load_settings() -> Result<ExecutionSettings, ExecutionError>`, `save_settings(changes: &ExecutionSettingsChange) -> Result<ExecutionSettings, ExecutionError>` (only `default`, editable jobs, and Golem's images change).
  - `install_provider(source: PluginSource) -> Result<ProviderEntry, ExecutionError>`: download or read, check the SHA-256, unpack to `<providers_dir>/.staging/<random>`, validate the manifest, then replace `<providers_dir>/<name>` with one rename (the old folder moved aside first and removed after); also writes `[providers.<name>] command` in the config when there is no table, or its command already points into the provider's installed folder; a command set by hand elsewhere stays.
  - `check_provider(name: &str) -> Result<(), ExecutionError>`: starts `<command> serve` through eevee-sandbox's client, initializes it with its config table's options, and calls `check`, giving `initialize` and `check` each 60 seconds, as eevee's contract and client do; past either, the client stops the provider ("didn't answer initialize within 60 seconds", or `check`). (Superseded during review: this plan first had Check run a one-shot `<command> check` under one 60-second limit, killing its process group on timeout, which isn't how jobs run a provider.)
  - `set_provider_key(name: &str, key: &str) -> Result<(), ExecutionError>`: runs `<command> set-key`, writes the key to its stdin, closes it; an error carries the provider's last stderr line with any occurrence of the key replaced by `•••`.
  - Tauri commands `load_execution_settings`, `save_execution_settings`, `install_execution_provider`, `check_execution_provider`, `set_execution_provider_key`, with DTOs and `CommandError` codes `execution-*`.

- [ ] **Step 1: Write the failing tests** in `tests/execution.rs`, with a fake provider folder whose `bin/fake` is a shell script (`check` sleeps or exits by an environment switch; `set-key` reads stdin into a file and can fail): `a_job_left_on_an_uninstalled_provider_shows_as_not_installed`, `check_stops_a_provider_that_doesnt_answer_within_60_seconds` (with the limit injectable for the test), `set_key_sends_the_key_on_stdin_and_a_failure_never_echoes_it`, `installing_over_a_provider_replaces_it_and_a_bad_checksum_leaves_the_old_one`, `saving_changes_only_editable_jobs_and_golem_images`. In `api.test.ts`, the five commands' wire names and arguments.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test -p prompting-time-core --test execution`
  Expected: FAIL.
- [ ] **Step 3: Implement `execution.rs`, the commands, and the bindings.**
- [ ] **Step 4: Run Prompting Time's Rust gates**
  Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo test --workspace --all-features`
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(execution): install, check, and key providers; read and write where jobs run`.

### Task 4: The Settings screen

**Files:**
- Create: `src/features/settings/SettingsScreen.tsx`, `src/features/settings/executionFields.ts`
- Modify: `src-tauri/src/menu_bar.rs` (app menu "Settings…", ⌘,), `src/app/App.tsx` (route), `src/features/agents/menuBar.ts` if menu actions are routed there
- Test: `src/features/settings/SettingsScreen.test.tsx`, `tests/browser` fixtures as the browser tests need

**Interfaces:**
- Consumes: Task 3's commands through `src/bridge/api.ts`; `searchSettingFields`, `SettingsSearch`, `Highlight` from `solid-ditto` 0.7.0.
- Produces: `executionFields(settings: ExecutionSettings): SettingField[]`: a group per product holding a choice per job (options `local` and each installed provider's name, plus the current value when it isn't installed) and, under Golem, the two image text fields. The screen: a "Where agent work runs" section drawn from those fields with the search box; a "Providers" section listing each provider with its version, a Check button showing the result inline, and, when `needs_key`, a Set key password field and button; an "Install provider…" button opening a dialog with the archive URL or file and its SHA-256, as the plugin install dialog does.

- [ ] **Step 1: Write the failing tests** in `SettingsScreen.test.tsx` with a fake bridge: `choosing_coreweave_for_reviews_saves_only_that_job`, `asks_swarms_and_chats_say_local_only_for_now_and_cant_change`, `a_job_on_an_uninstalled_provider_says_not_installed`, `searching_golem_image_shows_only_golems_image_fields`, `set_key_sends_the_key_once_and_clears_the_field`, and `check_shows_the_providers_reason_on_failure`.
- [ ] **Step 2: Run them to verify they fail**
  Run: `node_modules/.bin/vitest run src/features/settings`
  Expected: FAIL.
- [ ] **Step 3: Implement the screen, the menu item, and the route.**
- [ ] **Step 4: Run Prompting Time's frontend gates**: `vitest run`, `tsc -b`, `tsc --project tests/browser/tsconfig.json`, `eslint . --max-warnings=0 --ignore-pattern '.agents/**'`, `vite build`.
  Expected: PASS.
- [ ] **Step 5: Install the CoreWeave provider through the screen** in a dev build (`tauri dev`) from eevee's CoreWeave release archive, set the key, press Check, and set Golem's draft calls to `coreweave`; confirm `~/.config/eevee-sandboxs/config.toml` reads as the spec's example.
- [ ] **Step 6: Commit** `feat(settings): a Settings screen for where agent work runs`.
