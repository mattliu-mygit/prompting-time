# Execution providers, plan 4: Prompting Time's settings for where agent work runs

> **Superseded** by `2026-12-17-eevee-5-prompting-time.md` (agents now run through eevee, `~/repos/rust-eevee`). Kept for its history and rationale.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Settings screen in Prompting Time (⌘, from the app menu) where Matt installs providers, checks them, stores a provider's key, and picks where each product's jobs run, editing `~/.config/execution-providers/config.toml`, the file Golem and Whooper read.

**Architecture:** The `execution-provider` crate (plan 1) gains config writing that keeps the file's comments, and a reader for installed providers' manifests. Prompting Time's core gains an `execution` module that installs a provider archive into `~/.local/share/execution-providers/<name>/` with the plugin installer's download, checksum, and unpack steps, runs a provider's one-shot `check` and `set-key`, and reads and writes the config. Tauri commands expose these, and a new Settings screen draws them, with the settings search from the settings-search plan.

**Tech Stack:** Rust (prompting-time-core, src-tauri, `toml_edit`), SolidJS, `solid-ditto` 0.7.0, vitest.

**Spec:** `~/repos/prompting-time/docs/superpowers/specs/2026-12-16-execution-providers-design.md` (Configuration, Secrets). Depends on plan 1, and on the settings-search plan's Task 4 (Prompting Time on `solid-ditto` 0.7.0).

## Global Constraints

- The jobs the screen lists, with their config keys and labels: Whooper `review` "Reviews", `ask` "Asks", `swarm` "Swarms"; Golem `draft_calls` "Draft calls", `judge_calls` "Judge calls", `tool_calls` "Tool-using calls"; Prompting Time `chats` "Chats". Whooper's Asks and Swarms and Prompting Time's Chats show "Local only for now" and can't be changed.
- Golem's image settings appear under Golem: `calls_image` "Image for draft and judge calls", `tools_image` "Image for tool-using calls".
- A provider's key is entered in a password field, sent once to `<provider> set-key` on its stdin, and never stored by Prompting Time, written to its logs, or shown again; the field clears after saving.
- Saving the config keeps its comments and any keys the screen doesn't know.
- Installing a provider follows the plugin installer's rules: an archive URL or file with its SHA-256, refused on mismatch, unpacked into a staging folder and moved into place, refusing a manifest whose `contract_versions` don't include 1.
- Settings search: the screen builds a `SettingField` tree of its fields and filters it with `searchSettingFields`, with the same texts as the plugin settings form.

## Review Focus

- A config file Matt edited by hand, with comments and an unknown `[whooper] foo = 1`: saving one job keeps both. Test in Task 1.
- A provider whose `check` hangs: the screen shows "didn't answer within 30 seconds" and stays usable. Test in Task 2.
- Setting a key for a provider whose `set-key` exits nonzero: the screen shows the provider's stderr line, and the key isn't in it. Test in Task 2.
- A job set to a provider that's later uninstalled: the screen shows the job's value with "not installed", and Golem or Whooper refuse the job naming the provider (plans 2 and 3 already refuse unknown providers). Test in Task 3.
- Installing a provider over an installed one of the same name: replaced atomically; a failed install leaves the old one. Test in Task 2.

---

### Task 1: Config writing and installed providers in `execution-provider`

**Files:**
- Modify: `~/repos/rust-eevee/crates/execution-provider/src/config.rs`, `Cargo.toml` (`toml_edit`)
- Create: `crates/execution-provider/src/installed.rs`
- Test: `crates/execution-provider/tests/config_write.rs`, `tests/installed.rs`

**Interfaces:**
- Produces:
  - `config::Document::load(path: &Path) -> Result<Document, Error>` (missing file: empty), `Document::default_provider(&self) -> Option<String>`, `Document::job(&self, product: &str, job: &str) -> Option<String>`, `Document::set_default(&mut self, provider: Option<&str>)`, `Document::set_job(&mut self, product: &str, job: &str, provider: Option<&str>)` (`None` removes the key), `Document::setting(&self, product: &str, key: &str) -> Option<String>`, `Document::set_setting(&mut self, product: &str, key: &str, value: Option<&str>)`, `Document::set_provider_command(&mut self, name: &str, command: &str)`, `Document::save(&self, path: &Path) -> Result<(), Error>` (write to a temporary file in the same folder, then rename).
  - `installed::providers_dir() -> PathBuf` (`$EXECUTION_PROVIDERS_HOME`, else `~/.local/share/execution-providers`), `installed::list(dir: &Path) -> Vec<InstalledProvider>` where `InstalledProvider { name, title, version, contract_versions: Vec<u32>, command: Vec<String> (absolute), options_schema: serde_json::Value, needs_key: bool, folder: PathBuf }`, skipping folders whose `provider.json` doesn't fit `schema/provider-manifest-v1.json`.

- [ ] **Step 1: Write the failing tests:** `saving_one_job_keeps_comments_and_unknown_keys` (a file with a comment line and `[whooper] foo = 1`; `set_job("whooper","review",Some("coreweave"))` then `save`; the comment and `foo` remain, `review = "coreweave"` is added), `clearing_a_job_removes_its_key`, and `list_reads_valid_manifests_and_skips_others`.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test -p execution-provider --test config_write --test installed`
  Expected: FAIL.
- [ ] **Step 3: Implement** with `toml_edit`.
- [ ] **Step 4: Run the workspace tests**
  Run: `cargo test --workspace`
  Expected: PASS.
- [ ] **Step 5: Commit** `feat: write the config keeping comments; list installed providers`.

### Task 2: Prompting Time's core and commands

**Files:**
- Create: `crates/prompting-time-core/src/execution.rs`
- Modify: `crates/prompting-time-core/src/plugins/install.rs` (the download, checksum, and unpack steps callable for a provider archive, without changing plugin behavior), `crates/prompting-time-core/Cargo.toml` (`execution-provider`, as the other repos depend on it), `src-tauri/src/commands.rs`, `src-tauri/src/commands/dto.rs`, `src-tauri/src/commands/conversions.rs`, `src/bridge/types.ts` (regenerated with `PROMPTING_TIME_UPDATE_BINDINGS=1`), `src/bridge/api.ts`
- Test: `crates/prompting-time-core/tests/execution.rs`, `src/bridge/api.test.ts`

**Interfaces:**
- Produces, in `execution`:
  - `ExecutionSettings { default: Option<String>, jobs: Vec<JobSetting>, golem_images: GolemImages, providers: Vec<ProviderEntry> }`, where `JobSetting { product, job, label, provider: Option<String>, editable: bool }`, `GolemImages { calls_image: Option<String>, tools_image: Option<String> }`, `ProviderEntry { name, title, version, needs_key, installed: bool }` (a provider named in the config but not installed has `installed: false`).
  - `load_settings() -> Result<ExecutionSettings, ExecutionError>`, `save_settings(changes: &ExecutionSettingsChange) -> Result<ExecutionSettings, ExecutionError>` (only `default`, editable jobs, and Golem's images change).
  - `install_provider(source: PluginSource) -> Result<ProviderEntry, ExecutionError>`: download or read, check the SHA-256, unpack to `<providers_dir>/.staging/<random>`, validate the manifest, then replace `<providers_dir>/<name>` with one rename (the old folder moved aside first and removed after); also writes `[providers.<name>] command` in the config.
  - `check_provider(name: &str) -> Result<(), ExecutionError>`: runs `<command> check` with a 30-second limit, killing its process group on timeout ("didn't answer within 30 seconds").
  - `set_provider_key(name: &str, key: &str) -> Result<(), ExecutionError>`: runs `<command> set-key`, writes the key to its stdin, closes it; an error carries the provider's last stderr line with any occurrence of the key replaced by `•••`.
  - Tauri commands `load_execution_settings`, `save_execution_settings`, `install_execution_provider`, `check_execution_provider`, `set_execution_provider_key`, with DTOs and `CommandError` codes `execution-*`.

- [ ] **Step 1: Write the failing tests** in `tests/execution.rs`, with a fake provider folder whose `bin/fake` is a shell script (`check` sleeps or exits by an environment switch; `set-key` reads stdin into a file and can fail): `a_job_left_on_an_uninstalled_provider_shows_as_not_installed`, `check_stops_a_provider_that_doesnt_answer_within_30_seconds` (with the limit injectable for the test), `set_key_sends_the_key_on_stdin_and_a_failure_never_echoes_it`, `installing_over_a_provider_replaces_it_and_a_bad_checksum_leaves_the_old_one`, `saving_changes_only_editable_jobs_and_golem_images`. In `api.test.ts`, the five commands' wire names and arguments.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test -p prompting-time-core --test execution`
  Expected: FAIL.
- [ ] **Step 3: Implement `execution.rs`, the commands, and the bindings.**
- [ ] **Step 4: Run Prompting Time's Rust gates**
  Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo test --workspace --all-features`
  Expected: PASS.
- [ ] **Step 5: Commit** `feat(execution): install, check, and key providers; read and write where jobs run`.

### Task 3: The Settings screen

**Files:**
- Create: `src/features/settings/SettingsScreen.tsx`, `src/features/settings/executionFields.ts`
- Modify: `src-tauri/src/menu_bar.rs` (app menu "Settings…", ⌘,), `src/app/App.tsx` (route), `src/features/agents/menuBar.ts` if menu actions are routed there
- Test: `src/features/settings/SettingsScreen.test.tsx`, `tests/browser` fixtures as the browser tests need

**Interfaces:**
- Consumes: Task 2's commands through `src/bridge/api.ts`; `searchSettingFields`, `SettingsSearch`, `Highlight` from `solid-ditto` 0.7.0.
- Produces: `executionFields(settings: ExecutionSettings): SettingField[]`: a group per product holding a choice per job (options `local` and each installed provider's name, plus the current value when it isn't installed) and, under Golem, the two image text fields. The screen: a "Where agent work runs" section drawn from those fields with the search box; a "Providers" section listing each provider with its version, a Check button showing the result inline, and, when `needs_key`, a Set key password field and button; an "Install provider…" button opening a dialog with the archive URL or file and its SHA-256, as the plugin install dialog does.

- [ ] **Step 1: Write the failing tests** in `SettingsScreen.test.tsx` with a fake bridge: `choosing_coreweave_for_reviews_saves_only_that_job`, `asks_swarms_and_chats_say_local_only_for_now_and_cant_change`, `a_job_on_an_uninstalled_provider_says_not_installed`, `searching_golem_image_shows_only_golems_image_fields`, `set_key_sends_the_key_once_and_clears_the_field`, and `check_shows_the_providers_reason_on_failure`.
- [ ] **Step 2: Run them to verify they fail**
  Run: `node_modules/.bin/vitest run src/features/settings`
  Expected: FAIL.
- [ ] **Step 3: Implement the screen, the menu item, and the route.**
- [ ] **Step 4: Run Prompting Time's frontend gates**: `vitest run`, `tsc -b`, `tsc --project tests/browser/tsconfig.json`, `eslint . --max-warnings=0 --ignore-pattern '.agents/**'`, `vite build`.
  Expected: PASS.
- [ ] **Step 5: Install the CoreWeave provider through the screen** in a dev build (`tauri dev`) from plan 1's release archive, set the key, press Check, and set Golem's draft calls to `coreweave`; confirm `~/.config/execution-providers/config.toml` reads as the spec's example.
- [ ] **Step 6: Commit** `feat(settings): a Settings screen for where agent work runs`.
