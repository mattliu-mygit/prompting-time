# Execution providers, plan 1: contract, client, fake provider, conformance suite, CoreWeave provider

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A new repository, `~/repos/rust-eevee`, holding the provider contract, a Rust client library the three products will use, a `fake-provider` for their tests, a conformance suite any provider must pass, and a `coreweave-provider` built on CoreWeave's TypeScript SDK that passes the suite against Matt's Forge account.

**Architecture:** A product starts a provider once (`<provider> serve`) and speaks JSON-RPC 2.0 over its stdin and stdout, one JSON message per line; stderr is the provider's log. The Rust crate `execution-provider` holds the message types, the client, and the config loader. `fake-provider` (Rust) runs environments as temporary folders on the Mac. `coreweave-provider` (TypeScript, Node 22) maps each method onto `@coreweave/cwsandbox`. Later plans wire Golem (plan 2), Whooper (plan 3), and Prompting Time's settings (plan 4) to the client.

**Tech Stack:** Rust 2024 (serde, serde_json, tar, tempfile, toml), TypeScript on Node 22 with `@coreweave/cwsandbox`, vitest, esbuild.

**Spec:** `~/repos/prompting-time/docs/superpowers/specs/2026-12-16-execution-providers-design.md`

## Global Constraints

- Contract version is `1`. A provider lists the versions it speaks in `initialize`; the client refuses a provider that speaks no version it speaks, naming both.
- Transport: JSON-RPC 2.0, one message per line on stdin and stdout; the provider never writes anything else to stdout.
- Error kinds, exactly: `command_timeout`, `no_response`, `quota`, `auth`, `not_found`, `unsupported`, `invalid`, `provider`. Each error carries `kind`, a human `message`, and an optional `retry_after_seconds`.
- Secret values never appear in a command's arguments, in a provider message, in a log, or in a file the environment's commands can read. A job names secrets; the provider resolves them at `create`.
- `@coreweave/cwsandbox` is pinned to an exact version at least 7 days old when installed: `1.3.0` from 2026-12-18 on, else `1.2.0`. The lockfile is committed. No other runtime dependency in the CoreWeave provider.
- The Forge API key is read from `WANDB_API_KEY` when set, else from the macOS Keychain item with service `execution-providers.coreweave` and account `forge-api-key`. Never from the config file.
- Every environment carries the labels the caller passes. Label keys and values use only letters, digits, `_` and `-`, at most 58 characters together; the CoreWeave provider stores label `k` = `v` as the tag `k.v` (ruling R12; the SDK forbids `=` in tags).
- Config file: `~/.config/execution-providers/config.toml`; `default` and any job set to `local` mean the product's own code path, not a provider.
- New repositories are created locally only; nothing is pushed or published without Matt's say-so.
- Deferred from the spec: an environment definition takes a registry `image` only. Building from a `dockerfile` waits until a product needs it; until then images are built and pushed to a registry by hand. `docs/contract.md` says so.

## Review Focus

- A provider process that dies mid-request (crash, `kill`): every pending call returns `no_response` promptly instead of hanging, and later calls fail the same way. Test in Task 3.
- A command writing a large burst of output (10 MiB) or binary output: it arrives intact and in order, and doesn't block the provider. Test in Task 3.
- `delete` of an environment whose lifetime already ended, or that was never created: succeeds, so cleanup paths never fail. Test in Task 5.
- A `put` or `get` past the 64 MiB message limit: refused with `invalid` naming the limit, not a broken pipe. Test in Task 5.
- An unresolvable secret name at `create`: `invalid` naming the secret, and no environment left behind to bill. Test in Task 5 (fake) and Task 7 (CoreWeave mapping).

---

### Task 1: Repository, contract document, message types

**Files:**
- Create: `~/repos/rust-eevee/Cargo.toml` (workspace with `crates/execution-provider`, `crates/fake-provider`, `crates/conformance`)
- Create: `~/repos/rust-eevee/AGENTS.md` (build and test commands, the constraints above)
- Create: `~/repos/rust-eevee/docs/contract.md`
- Create: `~/repos/rust-eevee/schema/contract-v1.json`
- Create: `~/repos/rust-eevee/crates/execution-provider/src/lib.rs`, `src/types.rs`, `src/error.rs`
- Test: `~/repos/rust-eevee/crates/execution-provider/tests/schema.rs`

**Interfaces:**
- Produces, in `execution_provider::types` (all `serde` with `snake_case` fields; IDs are newtypes over `String`):
  - `EnvironmentId`, `SnapshotId`
  - `Capabilities { snapshots: bool, network_allowlist: bool, services: bool, stdin: bool, max_lifetime_seconds: u64, max_cpu: String, max_memory: String }`
  - `EnvironmentDefinition { image: String, install: Option<String>, workdir: String, resources: Resources, lifetime_seconds: u64, network: Network, secrets: Vec<String>, services: Option<String> }` where `Resources { cpu: String, memory: String }`, `Network` is the tagged enum `{"mode":"off"} | {"mode":"allow","hosts":[...]} | {"mode":"open"}`, and `services` is a Docker Compose file's text
  - `CreateRequest { definition: EnvironmentDefinition, labels: BTreeMap<String, String>, idempotency_key: String, from_snapshot: Option<SnapshotId> }`
  - `ExecRequest { argv: Vec<String>, cwd: Option<String>, env: BTreeMap<String, String>, timeout_seconds: u64, stdin: bool }`
  - `Stream { Stdout, Stderr }`
  - `Listed { id: EnvironmentId, labels: BTreeMap<String, String>, state: String }`
- Produces, in `execution_provider::error`: `ErrorKind` (the eight kinds, serialized as the strings in Global Constraints) and `Error { kind: ErrorKind, message: String, retry_after_seconds: Option<u64> }`, implementing `std::error::Error`.
- Wire methods (documented in `docs/contract.md`, validated by `schema/contract-v1.json`): `initialize`, `check`, `create`, `exec`, `cancel`, `put`, `get`, `snapshot`, `delete_snapshot`, `delete`, `list`; notifications `exec/output` (provider to client: `{request_id, stream, data_base64}`) and `exec/stdin` (client to provider: `{request_id, data_base64, close}`). An `exec` request's JSON-RPC id is its handle for `exec/output`, `exec/stdin`, and `cancel {request_id}`; its response, `{exit_code}`, comes when the command ends. `put {id, path, tar_base64}` and `get {id, path} -> {tar_base64}`; one message's decoded tar is at most 64 MiB. A JSON-RPC error has code `-32000` and `data` holding `{kind, retry_after_seconds}`.
- `snapshot` captures only the definition's `workdir`; `create` with `from_snapshot` restores it there.

- [ ] **Step 1: Write the failing test** `every_example_in_the_contract_round_trips_and_fits_the_schema` in `tests/schema.rs`: for each JSON example fenced as ```` ```json contract-example ```` in `docs/contract.md` (one per method's params, result, and each notification), parse it into its Rust type, serialize it back, assert equality with the original `serde_json::Value`, and assert it validates against `schema/contract-v1.json` (dev-dependency `jsonschema`). Also assert `serde_json::to_value(ErrorKind::CommandTimeout) == json!("command_timeout")`.
- [ ] **Step 2: Run it to verify it fails**
  Run: `cargo test -p execution-provider --test schema`
  Expected: compile error, types not defined.
- [ ] **Step 3: Write `docs/contract.md`, `schema/contract-v1.json`, and the types.** `contract.md` states the transport, each method with a `contract-example` for its params and result, the error kinds with when each applies, versioning, the 64 MiB limit, and that `install` is run by the client (Task 3), not the provider.
- [ ] **Step 4: Run the test to verify it passes**
  Run: `cargo test -p execution-provider --test schema`
  Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  cd ~/repos/rust-eevee && git init -q && git add -A && git commit -m "feat: contract v1 document, schema, and message types"
  ```

### Task 2: `fake-provider`

**Files:**
- Create: `crates/execution-provider/src/fake/mod.rs`, `src/fake/server.rs` (the JSON-RPC loop), `src/fake/environments.rs` (environments as folders), behind the crate feature `fake`
- Create: `crates/fake-provider/src/main.rs` (calls `execution_provider::fake::serve`)
- Test: `crates/fake-provider/tests/wire.rs`

**Interfaces:**
- Consumes: Task 1's types and wire methods.
- Produces: `execution_provider::fake::serve(state: &Path) -> std::io::Result<()>` (feature `fake`), which serves the contract on stdin and stdout until stdin closes, so Golem and Whooper can each build a three-line test binary from it; and the binary `fake-provider` with `serve`, whose state lives under `$FAKE_PROVIDER_STATE` (required). An environment is `<state>/envs/<id>/` holding `meta.json` (labels, deadline, definition) and `root/`; paths in `exec`, `put`, and `get` resolve inside `root/` (`/workspace/x` becomes `root/workspace/x`); a path escaping `root/` is `invalid`. Commands run on the Mac with `root/` + `cwd` as their folder, in a process group of their own, killed with it on `cancel` or timeout. Secrets resolve from `FAKE_PROVIDER_SECRET_<NAME>` in the provider's environment and are passed to every command of that environment; an unset one fails `create` with `invalid` naming it, creating nothing. A snapshot copies `root/<workdir>` to `<state>/snapshots/<id>/`. An environment past its deadline behaves as deleted. Capabilities: all `true`, `max_lifetime_seconds: 2592000`; `FAKE_PROVIDER_CAPABILITIES` (JSON) overrides any field. The fake doesn't enforce networks or run images, which `docs/contract.md` says.

- [ ] **Step 1: Write the failing test** `a_session_over_stdio_creates_runs_and_deletes` in `tests/wire.rs`: spawn `fake-provider serve` with a temporary state folder; write raw JSON lines for `initialize` (assert result `contract_version == 1`), `create` (assert an `id`), `exec` of `["sh","-c","echo out; echo err >&2; exit 3"]` (assert one `exec/output` notification per stream with base64 of `"out\n"` and `"err\n"`, then the response `{exit_code: 3}`), `delete`, then `exec` again (assert error `data.kind == "not_found"`).
- [ ] **Step 2: Run it to verify it fails**
  Run: `cargo test -p fake-provider --test wire`
  Expected: FAIL, binary missing.
- [ ] **Step 3: Implement the server loop and the environments.** The loop reads requests on one thread, runs each on its own thread, and writes every outgoing line through one locked writer, so output from concurrent commands never interleaves mid-line.
- [ ] **Step 4: Run the test to verify it passes**
  Run: `cargo test -p fake-provider --test wire`
  Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add crates/fake-provider Cargo.toml Cargo.lock && git commit -m "feat: fake-provider, environments as local folders"
  ```

### Task 3: Rust client

**Files:**
- Create: `crates/execution-provider/src/client.rs`
- Test: `crates/execution-provider/tests/client.rs`

**Interfaces:**
- Consumes: Task 1's types; Task 2's `fake-provider` as the test provider (dev-dependency through its built binary path, `env!("CARGO_BIN_EXE_fake-provider")` via a workspace test helper).
- Produces, in `execution_provider::client`:
  - `Provider::spawn(command: &[String], options: &serde_json::Value, env: &[(String, String)]) -> Result<Provider, Error>`: starts `<command> serve`, sends `initialize {contract_versions: [1], options}`, keeps the provider's stderr in a 64 KiB ring that error messages quote.
  - `Provider::capabilities(&self) -> &Capabilities`
  - `Provider::check(&self) -> Result<(), Error>`
  - `Provider::create(&self, request: &CreateRequest) -> Result<EnvironmentId, Error>`: after the provider's `create`, runs `definition.install`, when set, as `exec ["sh","-c",<install>]` in `workdir` with the remaining lifetime as its timeout; a nonzero exit deletes the environment and returns `invalid` with the install's last 4 KiB of output.
  - `Provider::exec(&self, id: &EnvironmentId, request: &ExecRequest, output: &mut dyn FnMut(Stream, &[u8]), cancelled: &dyn Fn() -> bool) -> Result<i32, Error>`: polls `cancelled` every 200 ms and sends `cancel` when it turns true, then returns `Error { kind: Provider, message: "cancelled" }` once the provider confirms. (Golem's `Cancelled` closure plugs in here.)
  - `Provider::start(&self, id: &EnvironmentId, request: &ExecRequest) -> Result<Running, Error>` for `stdin: true`, with `Running::write(&self, data: &[u8])`, `Running::close_stdin(&self)`, `Running::cancel(&self)`, `Running::next(&self) -> Option<(Stream, Vec<u8>)>`, and `Running::wait(self) -> Result<i32, Error>`.
  - `Provider::put(&self, id: &EnvironmentId, path: &str, tar: &[u8]) -> Result<(), Error>`, `get(&self, id: &EnvironmentId, path: &str) -> Result<Vec<u8>, Error>`, `snapshot(&self, id: &EnvironmentId) -> Result<SnapshotId, Error>`, `delete_snapshot(&self, id: &SnapshotId) -> Result<(), Error>`, `delete(&self, id: &EnvironmentId) -> Result<(), Error>`, `list(&self, labels: &BTreeMap<String, String>) -> Result<Vec<Listed>, Error>`.
  - `Provider` is `Send + Sync`; calls from many threads share one provider process. Dropping it closes stdin and kills the process after 5 seconds.

- [ ] **Step 1: Write the failing tests** in `tests/client.rs`:
  - `create_exec_put_get_snapshot_list_delete_against_the_fake`: the full sequence, asserting exit code 3 and both streams as in Task 2, a `put` then `get` of a tar holding `a.txt` (mode 0755) returning the same bytes, a snapshot restored into a second environment that sees `workdir/a.txt` and not a file written outside `workdir`, `list` by a unique label finding both environments, and `list` after `delete` finding neither.
  - `a_provider_that_dies_fails_every_pending_and_later_call_with_no_response`: start `exec ["sleep","60"]` on one thread, kill the provider process (its pid from `Provider::pid()`, test-only), assert the `exec` returns `no_response` within 2 seconds, then `check()` also returns `no_response`.
  - `ten_mebibytes_of_binary_output_arrive_intact_and_in_order`: `exec ["head","-c","10485760","/dev/urandom"]` piped through `tee` into `root/out.bin`; assert the collected stdout equals `get` of `out.bin`.
  - `stdin_round_trips_through_start`: `start ["cat"]`, write `"hello\n"`, close stdin, assert stdout `"hello\n"` and exit 0.
  - `cancel_stops_a_running_command`: `exec ["sleep","60"]` with `cancelled` returning true after 300 ms; assert it returns within 3 seconds.
  - `a_failing_install_deletes_the_environment`: `install: "echo broken >&2; exit 1"`; assert `invalid` containing `broken`, and `list` by its label is empty.
  - `a_provider_speaking_only_contract_2_is_refused_naming_both_versions`: `FAKE_PROVIDER_CONTRACT_VERSIONS=[2]` (a fake option for this test); assert the error message contains `1` and `2`.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test -p execution-provider --test client`
  Expected: compile error, `client` not defined.
- [ ] **Step 3: Implement the client.** One reader thread routes responses to waiting calls by id and `exec/output` notifications to their exec's channel; when the reader sees end of file, every waiting call and every later call gets `no_response` quoting the stderr ring.
- [ ] **Step 4: Run them to verify they pass**
  Run: `cargo test -p execution-provider --test client`
  Expected: PASS, all seven.
- [ ] **Step 5: Commit**
  ```bash
  git add -A && git commit -m "feat: Rust client for contract v1"
  ```

### Task 4: Config loader

**Files:**
- Create: `crates/execution-provider/src/config.rs`
- Test: `crates/execution-provider/tests/config.rs`

**Interfaces:**
- Produces, in `execution_provider::config`:
  - `Config::load() -> Result<Config, Error>` reads `$EXECUTION_PROVIDERS_CONFIG`, else `~/.config/execution-providers/config.toml`; a missing file is an empty config (everything local).
  - `Config::provider_for(&self, product: &str, job: &str) -> Result<Option<ProviderSpec>, Error>`: the job's setting, then `[<product>].default`, then the top-level `default`; `None` for `local` or unset. A name with no `[providers.<name>]` table is `invalid` naming the file and the name.
  - `ProviderSpec { name: String, command: Vec<String>, options: serde_json::Value }`: `command` is `[providers.<name>].command`, a string with `~` expanded or an array; `options` is the rest of that table as JSON.

- [ ] **Step 1: Write the failing test** `jobs_override_products_which_override_the_default`: with the spec's example config (default `local`, `[whooper] review = "coreweave"`, `[golem] draft_calls = "coreweave"`, `judge_calls = "local"`), assert `provider_for("whooper","review")` is `coreweave` with `options == {"team": "matt-forge-team"}`, `provider_for("whooper","ask")` is `None`, `provider_for("golem","judge_calls")` is `None`, and a job naming `nowhere` is `invalid` with `nowhere` in the message. Also `a_missing_config_file_means_everything_runs_locally`.
- [ ] **Step 2: Run it to verify it fails**
  Run: `cargo test -p execution-provider --test config`
  Expected: compile error.
- [ ] **Step 3: Implement `Config`.**
- [ ] **Step 4: Run it to verify it passes**
  Run: `cargo test -p execution-provider --test config`
  Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add -A && git commit -m "feat: config loader, job then product then default"
  ```

### Task 5: Conformance suite

**Files:**
- Create: `crates/conformance/src/lib.rs` (the cases), `src/main.rs` (binary `conformance <provider command...>`)
- Test: `crates/conformance/tests/fake.rs`

**Interfaces:**
- Consumes: Task 3's client.
- Produces: `conformance::run(spec: &Settings) -> Report` and the binary, where `Settings { command: Vec<String>, options: serde_json::Value, image: String, secret: Option<(String, Option<String>)>, allowed_host: Option<String>, blocked_host: Option<String>, skip: Vec<String> }` comes from flags `--image`, `--secret NAME[=VALUE]` (VALUE when the suite may know it, as with the fake), `--allowed-host`, `--blocked-host`, `--skip <case>`. `Report` lists each case as passed, failed with a reason, or skipped with a reason; the binary exits 1 on any failure. Every environment it creates carries the label `conformance=<random>` and is deleted at the end, pass or fail.
- Cases, each a function named as below: `initialize_speaks_contract_1`, `check_succeeds`, `exec_returns_the_exit_code_and_both_streams`, `a_command_past_its_timeout_is_command_timeout`, `stdin_round_trips`, `cancel_stops_a_command`, `put_then_get_round_trips_modes`, `put_past_64_mib_is_invalid_naming_the_limit`, `a_snapshot_restores_only_the_workdir`, `list_finds_by_labels_and_forgets_after_delete`, `deleting_twice_or_a_never_created_id_succeeds`, `an_unknown_id_is_not_found`, `a_secret_reaches_commands_and_never_the_messages` (presence, and value when known), `an_unknown_secret_is_invalid_and_creates_nothing`, `the_same_idempotency_key_returns_the_same_environment`, `the_network_allowlist_reaches_only_allowed_hosts` (with `--allowed-host` and `--blocked-host`, using `python3 -c` urllib in the image; skipped without them), `a_lifetime_ends_the_environment` (lifetime 60 seconds, then `exec` after 90 seconds is `not_found`; slow, skippable).

- [ ] **Step 1: Write the failing test** `the_fake_passes_every_case_it_can_run` in `tests/fake.rs`: run the suite against `fake-provider` with `--secret CONFORMANCE_SECRET=s3cret` (set in the fake's environment) and `--skip the_network_allowlist_reaches_only_allowed_hosts`; assert no case failed and only the network case was skipped.
- [ ] **Step 2: Run it to verify it fails**
  Run: `cargo test -p conformance --test fake`
  Expected: compile error.
- [ ] **Step 3: Implement the cases and the binary.** Fix in `fake-provider` whatever the cases expose; a case that the contract document doesn't settle gets its rule written into `docs/contract.md` in the same commit.
- [ ] **Step 4: Run it to verify it passes**
  Run: `cargo test --workspace`
  Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add -A && git commit -m "feat: conformance suite, passing against fake-provider"
  ```

### Task 6: CoreWeave provider: method mapping and the serve loop

**Files:**
- Create: `providers/coreweave/package.json` (exact `@coreweave/cwsandbox` per Global Constraints; dev: `typescript`, `vitest`, `esbuild`, `@types/node`, each at an exact version at least 7 days old), `package-lock.json`, `tsconfig.json`
- Create: `providers/coreweave/src/sdk.ts` (the only file importing `@coreweave/cwsandbox`; exports the `Sandboxes` interface below and `createSandboxes(key: string, team: string | undefined): Sandboxes`)
- Create: `providers/coreweave/src/methods.ts` (contract methods over a `Sandboxes`), `src/errors.ts`, `src/serve.ts` (JSON-RPC loop over stdio), `src/main.ts`
- Test: `providers/coreweave/test/methods.test.ts`, `test/errors.test.ts`, `test/serve.test.ts`

**Interfaces:**
- Consumes: the wire format of Task 1 (`docs/contract.md`).
- Produces: `interface Sandboxes` with exactly what `methods.ts` needs: `create(options)`, `exec(id, argv, {cwd, env, timeoutSeconds, stdin, onOutput, signal})`, `writeFiles(id, path, tar)`, `readFiles(id, path)`, `snapshot(id)`, `deleteSnapshot(id)`, `delete(id)`, `list(tags)`, each a thin call into the SDK. `methods.ts` holds the mapping:
  - `create`: `containerImage` from `image`; `resources`; `maxLifetimeSeconds` from `lifetime_seconds`; `requestId` from `idempotency_key`; `tags` as `k=v`; a scratch volume mounted at `workdir` with `fileSystemSnapshot.restoreFromSnapshotId` from `from_snapshot`; network `off` as `{denyEgress: true, denyIngress: true, dnsEgress: "deny"}`, `allow` as one DNS egress rule per host, `open` as an `any` egress rule; `secrets` as Forge secret references in the `wandb` store with the variable named as the secret; `services` as the Compose sandbox form. A capability CoreWeave lacks for a request is `unsupported`.
  - `initialize` reports `snapshots`, `network_allowlist`, `services`, and `stdin` true, `max_lifetime_seconds: 2592000`.
- `errors.ts`: `toKind(error: unknown): {kind, message, retry_after_seconds?}`: CoreWeave's occupancy quota error (`CWSANDBOX_OCCUPANCY_QUOTA_EXCEEDED`, HTTP 429) is `quota` with its retry hint; authentication errors are `auth`; not-found is `not_found`; a command deadline is `command_timeout`; lost streams and deadlines on calls to CoreWeave are `no_response`; field violations are `invalid`; anything else is `provider`.

- [ ] **Step 1: Write the failing tests** with an in-memory `Sandboxes` double:
  - `methods.test.ts` `create maps the definition onto CoreWeave's options`: assert the options object for a definition with `network: {mode: "allow", hosts: ["api.devin.ai"]}`, `secrets: ["DEVIN_TOKEN"]`, labels `{owner: "a1b2", product: "golem"}`, and `from_snapshot: "s1"` equals the expected object, including tags `["owner=a1b2", "product=golem"]` and the scratch volume at `workdir` restoring `s1`.
  - `methods.test.ts` `network off denies egress, ingress, and DNS`, and `open grants any egress`.
  - `errors.test.ts` `a quota error is quota with its retry hint`: a double of the SDK error with reason `CWSANDBOX_OCCUPANCY_QUOTA_EXCEEDED` and retry info 5 seconds maps to `{kind: "quota", retry_after_seconds: 5}`; plus one test per other kind.
  - `serve.test.ts` `a session over stdio streams exec output and the exit code`: drive `serve` with lines in and lines out over the double; assert `exec/output` notifications precede the `{exit_code}` response and that nothing but JSON lines reaches stdout.
  - `serve.test.ts` `a secret value never appears in a message or the log`: the double resolves `DEVIN_TOKEN` to `tok-123`; run `create` and an `exec` that fails; assert `tok-123` appears in no stdout line and no stderr line.
- [ ] **Step 2: Run them to verify they fail**
  Run: `cd providers/coreweave && npm ci && npx vitest run`
  Expected: FAIL, modules missing.
- [ ] **Step 3: Implement `sdk.ts`, `methods.ts`, `errors.ts`, `serve.ts`.** Read the SDK's own type definitions in `node_modules/@coreweave/cwsandbox` for the exact option names; the mapping above says which concept goes where.
- [ ] **Step 4: Run them to verify they pass**
  Run: `npx vitest run && npx tsc --noEmit`
  Expected: PASS, no type errors.
- [ ] **Step 5: Commit**
  ```bash
  git add providers/coreweave && git commit -m "feat: coreweave-provider maps contract v1 onto the CoreWeave SDK"
  ```

### Task 7: CoreWeave provider: key, one-shot commands, bundle, live conformance

**Files:**
- Create: `providers/coreweave/src/key.ts`, `providers/coreweave/bin/coreweave-provider` (a `#!/usr/bin/env node` launcher for `dist/coreweave-provider.mjs`), `providers/coreweave/README.md`
- Create: `providers/coreweave/provider.json` and `scripts/build-release` (repo root)
- Create: `schema/provider-manifest-v1.json`
- Modify: `providers/coreweave/package.json` (script `build`: esbuild bundling `src/main.ts` into `dist/coreweave-provider.mjs`, Node 22 target)
- Test: `providers/coreweave/test/key.test.ts`, `test/cli.test.ts`

**Interfaces:**
- Consumes: Task 6.
- Produces: `provider.json`, fitting `schema/provider-manifest-v1.json`: `{"manifest_version": 1, "name": "coreweave", "title": "CoreWeave Sandboxes", "version": "0.1.0", "contract_versions": [1], "command": ["bin/coreweave-provider"], "options": <JSON Schema of the options, here `team`>, "needs_key": true}`, with `command` relative to the provider's folder. `scripts/build-release coreweave` builds and writes `release/coreweave-provider-<version>.tar.gz` (the folder holding `provider.json`, `bin/`, `dist/`) and prints its SHA-256; Prompting Time installs that archive (plan 4). `coreweave-provider serve`; one-shot `check`, `list --label k=v...`, `delete <id>`, and `set-key`, which reads the key from stdin (never an argument) and stores it with `security add-generic-password -U -s execution-providers.coreweave -a forge-api-key -w`; `key.ts` `forgeKey(env, run): string` reads `WANDB_API_KEY`, else `security find-generic-password -s execution-providers.coreweave -a forge-api-key -w`, else throws `auth` naming `set-key`. Options from `initialize`: `team` (the Forge team, passed as `WANDB_ENTITY` to the SDK).

- [ ] **Step 1: Write the failing tests:** `key.test.ts` `the environment wins over the Keychain, and a missing key names set-key` (with an injected `run`), and `set-key passes the key on stdin, never in argv` (assert the recorded argv has no key and the recorded stdin does); `cli.test.ts` `list prints one line per environment with its labels` over the double.
- [ ] **Step 2: Run them to verify they fail**
  Run: `npx vitest run`
  Expected: FAIL.
- [ ] **Step 3: Implement `key.ts`, the one-shot commands in `main.ts`, the build, and the README** (install, `set-key`, the config table, updating the pinned SDK: bump, `npm ci`, `npm run build`, rerun live conformance).
- [ ] **Step 4: Run them to verify they pass, then build**
  Run: `npx vitest run && npm run build && ./bin/coreweave-provider check`
  Expected: tests PASS; `check` exits 0 with the Forge key from `~/.netrc`'s `api.forge.coreweave.com` entry exported as `WANDB_API_KEY` for this command only.
- [ ] **Step 5: Run the conformance suite live against CoreWeave**
  Run (Matt's Forge account; creates and deletes a handful of 1-CPU sandboxes for a few minutes):
  `cargo run -p conformance -- --image python:3.12-slim --allowed-host pypi.org --blocked-host example.com --skip a_secret_reaches_commands_and_never_the_messages --skip an_unknown_secret_is_invalid_and_creates_nothing -- providers/coreweave/bin/coreweave-provider`
  Expected: every case passes or is skipped; `coreweave-provider list --label conformance=<id>` prints nothing afterwards. The two secret cases need a Forge team secret named `CONFORMANCE_SECRET`; run them once Matt adds it, with `--secret CONFORMANCE_SECRET`.
- [ ] **Step 6: Build the release archive**
  Run: `scripts/build-release coreweave && tar -tzf release/coreweave-provider-0.1.0.tar.gz | head`
  Expected: the archive lists `coreweave-provider/provider.json`, `bin/coreweave-provider`, and `dist/coreweave-provider.mjs`, and no `node_modules`; `release/` stays out of git.
- [ ] **Step 7: Commit**
  ```bash
  git add -A && git commit -m "feat: coreweave-provider key handling, one-shot commands, bundle, and release archive; passes conformance live"
  ```
