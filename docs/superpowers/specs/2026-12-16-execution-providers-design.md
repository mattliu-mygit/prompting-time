# Execution providers: run agent work locally, on CoreWeave, or on another cloud

Status: draft for Matt's approval, 2026-12-16.

## Intent

Prompting Time, Whooper, and Golem all run coding agents and the commands those agents start. Today
all of it runs on Matt's Mac: Prompting Time's chats run the Claude, Codex, and Devin CLIs in
worktrees; Whooper's reviews check out a PR, run a setup script (Go modules, MySQL and ClickHouse
in Docker), run an agent, and tear down; Golem's experiments run model CLIs, and its tool-using
calls run Devin inside local Smol microVMs. On busy days the Mac runs at a load average of 40 to 50.

Matt wants one configurable choice of where that work runs, the same across the three products:
locally as today, on CoreWeave Sandboxes (CoreWeave Forge's isolated microVMs), or on another cloud,
all configured from the Mac.

He picked the design where each place to run is a small external program, a provider, that speaks
one contract, because he does not want to keep up with CoreWeave's API changes: the CoreWeave
provider wraps CoreWeave's own SDK at a pinned version, and the products never see CoreWeave's API.

## Goals

- One contract that every provider implements, and that all three products call.
- A `coreweave` provider built on the official `@coreweave/cwsandbox` TypeScript SDK, pinned to an
  exact version, so a CoreWeave API change means bumping that version and rerunning the provider
  tests.
- Configuration on the Mac: a default provider, overridden per product and per kind of job, such as
  Whooper reviews on CoreWeave while Asks stay local.
- Local stays the default, and behaves exactly as today. Every job kind that can run on a provider
  can still run locally, chosen by configuration.
- Adding another cloud means writing another provider, with no release of the three products.
- The products' existing safety rules hold on every provider: Whooper's agent has no GitHub login;
  Golem's tool-using calls reach only their model's API hosts; secrets never travel in command
  arguments, files the agent can read, or logs.

## Non-goals

- A hosted job queue, or work that continues while the Mac is asleep (approach C below). The
  contract leaves room for it later.
- Moving the products themselves (Prompting Time's window, Whooper's round loop, Golem's daemon) off
  the Mac. Only the jobs they start move.
- Providers for clouds other than CoreWeave in this project. The contract must make one easy to
  write; the first other one waits for a concrete need.
- GPU work.

## Anti-goals

These would make the project a failure even if it worked:

- A CoreWeave API change that breaks a product, or needs product code changed.
- Any regression for local runs, which most work keeps using.
- A cloud run with weaker isolation than the local run it replaces, such as an agent that can reach
  GitHub with Matt's login, or a Golem call that can reach any host.
- Sandboxes left running and billing after a crash, with no way to find them.

## Constraints

- All three products are Rust. CoreWeave's SDKs are Python and TypeScript; its API is published as
  OpenAPI and Protobuf, and command execution and streaming are more than plain REST.
- CoreWeave Sandboxes need a Forge Pro or Enterprise plan with Sandboxes enabled for the
  organization. Forge secret injection needs a Forge API key (`WANDB_API_KEY`), not a CoreWeave
  access token. A sandbox's lifetime is fixed when it's created (up to 30 days), the default quota is
  2,000 concurrent sandboxes on Forge Pro, and network egress is granted per DNS name or address
  range at creation.
- Prompting Time's plugin settings have no secret storage today.
- Forge injects a sandbox's secrets as environment variables when it creates the sandbox, so every
  process in it can read them; there is no way to give one command a secret the next can't see.
- Access, checked 2026-12-16: the Forge API key in `~/.netrc` (`api.forge.coreweave.com`) created a
  serverless sandbox, ready in 2.8 seconds, with `cwsandbox` 1.28.0. The `api.wandb.ai` key also
  authenticates; W&B auth can't list runners, which only matters for CKS placement.
- Whooper's example-org/example-monorepo setup script needs Flox, Go modules downloaded with Matt's login, Bun for the
  frontend, and MySQL and ClickHouse containers started with Docker.

## Approaches considered

**A. Providers as small external programs (chosen).** Each product talks to a provider program over
one contract. Local, CoreWeave, and later clouds are separate programs. A provider can use any
language, so the CoreWeave one uses CoreWeave's SDK and inherits its fixes. Adding a cloud needs no
product release, which avoids what happened to OpenHands, which removed four cloud backends from its
core because they cost too much to maintain. It fits what exists: Prompting Time already installs
and configures plugins, Golem already shells out to the `smol` CLI behind its `Machine` trait, and
the products' tests already fake CLIs with shell scripts. DevPod runs Docker, SSH, Kubernetes, AWS,
GCP, and Azure behind the same kind of provider manifest. Costs: an extra process, a contract that
becomes a public interface to version, and errors that cross a process boundary.

**B. Built-in Rust backends in a shared crate.** Typed end to end with no extra process, but every
cloud is Rust work in the products and a release of all three, with no official CoreWeave Rust SDK:
the products would carry a hand-written client and follow CoreWeave's API changes, which Matt ruled
out.

**C. Workers that pull jobs from a queue.** The only design that keeps working while the Mac sleeps,
and the safest network shape (outbound only), as Buildkite, Cursor's self-hosted machines, and Devin
Outposts do. But cloud workers can't reach a queue on the Mac, so it needs a hosted service, moves
the products' local state off the Mac, fits interactive chats poorly, and still needs A or B to
start workers. It can be built on A later.

## Design

### Parts

1. **The contract**: the methods a provider implements, their messages, and the error kinds, published
   as a JSON Schema with a conformance test suite.
2. **Providers**: `coreweave` first, and a `fake` provider for the products' tests. Each provider is
   an executable with a small manifest naming it, its version, the contract version it speaks, and
   its options.
3. **Configuration**: one file on the Mac that all three products read, and that Prompting Time can
   edit.
4. **Product integrations**, in three phases: Golem's tool-using calls, then Whooper's reviews, then
   Prompting Time's chats.

### The contract

**Transport.** A product starts the provider once (`<provider> serve`) and speaks JSON-RPC 2.0 over
its stdin and stdout, one message per line, for as long as it needs it; stderr is the provider's
log. This is the shape Prompting Time and Golem already use for ACP agent sessions. One long-lived
process avoids starting Node for every operation, carries streams for many concurrent commands, and
gives cancellation a channel. The same executable also answers one-shot commands for scripts and
humans (`<provider> check`, `<provider> list --label …`, `<provider> delete <id>`), which call the
same code.

**Methods.**

- `initialize`: the contract versions each side speaks, and the provider's capabilities: snapshots,
  network allowlists, multi-container environments (services), maximum lifetime, maximum CPU and
  memory. A product checks the capabilities its job needs before it starts work, and refuses with
  a clear message rather than failing halfway.
- `check`: credentials work and capacity is available, with a reason when not.
- `create`: an environment from an environment definition, with labels, a lifetime, and an
  idempotency key, so a retried create can't make a second environment; returns the environment's
  ID. A `from_snapshot` field creates it from a snapshot instead.
- `exec`: runs a command (argv, folder, environment variables, timeout) and
  streams stdout and stderr as notifications, with the exit code last. Optionally keeps stdin open
  so the product can write to it, which chats need. `cancel` stops a running command.
- `put` and `get`: files and folders in and out, as tar streams, with size limits.
- `snapshot`: captures an environment's working folder for `create` to start from.
- `delete`: stops and removes an environment; deleting one that's already gone succeeds.
- `list`: environments with given labels, for cleanup.

**Errors.** Every error has a kind the product can act on: `command_timeout` (the command ran past
its deadline), `no_response` (the provider lost contact; the command may still be running),
`quota`, `auth`, `not_found`, `unsupported` (a capability the provider lacks), `invalid`, and
`provider` (anything else), each with a message for people. Retries depend on the kind: Inspect
learned to separate a command's timeout from the platform's.

**Versioning.** The contract has a major version. A provider lists the versions it speaks in
`initialize`; a product refuses a provider that speaks none of its versions, naming both.

### The environment definition

What a job asks a provider to create, the same fields Codex Cloud, Cursor, and Harbor settled on:

- `image` (a registry reference), or `dockerfile` with a build context;
- `install`: a script run once after creation, which must be safe to run again;
- `resources`: CPU and memory;
- `lifetime`: the most the environment may live, which the provider enforces even if the product
  crashes;
- `network`: `off`, `allow` with a list of DNS names, or `open`;
- `secrets`: names, which the provider resolves and injects as environment variables at `exec` time
  (see Secrets);
- `services`: optional extra containers, such as MySQL and ClickHouse, for a provider with that
  capability (CoreWeave builds these from a supported Docker Compose file).

Each product keeps the environment definitions for its jobs in its own config: Whooper per repo,
Golem per tool-using runtime.

### Secrets

A job names secrets; it never carries their values. Secrets belong to an environment: the provider
resolves each name at `create`, and every command in that environment can read it. The provider
resolves names this way:

- `coreweave` resolves names in the Forge team's Secret Manager, which injects them when it creates
  the sandbox, so the value never passes through the Mac or the provider's messages.
- `fake` reads them from its own environment, for tests.

A name the provider can't resolve fails `create` with kind `invalid`, naming the secret. Agent
logins reach environments only this way: Devin's login token for Golem's calls and Whooper's
reviews, an Anthropic or OpenAI key for Claude Code or Codex.

**Secrets for setup only.** A secret that setup needs and the agent must not have, such as a GitHub
token for downloading Go modules, goes in a separate setup environment: the job creates an
environment with that secret, runs setup there, `snapshot`s the working folder, deletes it, and
runs the agent in a new environment created from the snapshot, without the secret. Anything setup
must leave for the agent, such as Go's module cache, has to live inside the snapshotted folder. A
provider that can give one command a secret no other command sees could declare that capability
later and skip the second environment; CoreWeave can't today.

The provider's own credential (the Forge API key) lives in the macOS Keychain, which the provider
reads; Prompting Time's settings page writes it there. It never goes in the config file.

### Configuration

One TOML file at `~/.config/execution-providers/config.toml` (the name is the builder's call):

```toml
default = "local"

[providers.coreweave]
command = "~/.local/share/execution-providers/coreweave/bin/coreweave-provider"
team = "matt-forge-team"        # the Forge team whose secrets and billing it uses

[whooper]
review = "coreweave"            # Asks and swarms stay on the default

[golem]
draft_calls = "coreweave"
judge_calls = "local"
tool_calls = "coreweave"
```

Precedence: a job's own setting, then the product's, then `default`. `local` is reserved and means
the product's own code path as today (below). Each product reads only its own section and the
providers it names; a product with no section behaves as today. Prompting Time gets a settings page
for this file and installs providers the way it installs plugins.

### Local means today's code

`local` is not a provider program. Each product keeps its current local code path unchanged, and
calls the contract only for a job configured to another provider. This keeps the anti-goal of no
local regressions cheap to hold, at the cost of two code paths per job kind. Golem is the exception
that already has the seam: its Smol path becomes one implementation of `Machine` and the provider
path another.

### The CoreWeave provider

- TypeScript on Node 22, depending only on `@coreweave/cwsandbox`, pinned to an exact version, with
  its lockfile committed. It is bundled into one file so installing it needs no `npm install`.
- Labels map to CoreWeave tags; `list` filters by tag. Every environment carries `owner` (the
  Mac's and product's identity), `product`, and `job` labels.
- `create` passes the idempotency key as CoreWeave's `requestId`, the lifetime as its maximum
  lifetime, the network allowlist as egress DNS rules, secret names as Forge secret references, and
  `services` as a Compose file.
- `snapshot` and `from_snapshot` use CoreWeave's file system snapshots.
- Updating CoreWeave means bumping the pinned SDK and running the conformance suite against a live
  CoreWeave account.

### Lifecycle and cleanup

- Every product deletes an environment when its job ends, on success, failure, timeout, or cancel,
  as Golem already does for Smol branches.
- Every environment has a lifetime, so a crash bills at most until that lifetime.
- Each product sweeps its own leftovers when it starts: `list` by its `owner` and `product` labels,
  then `delete`, as Golem's daemon does for Smol machines.
- A per-job "keep for debugging" switch skips the delete, and the job's log names the environment's
  ID and the command to delete it.

### Phase 1: Golem's experiment calls

All of an experiment's model calls can move: draft calls, judge calls, and tool-using calls, each
kind configured on its own (`draft_calls`, `judge_calls`, `tool_calls`), and each still able to run
locally.

**Draft and judge calls.** Today these run a model CLI on the Mac, each with an isolated `HOME`, an
empty workspace, and tools denied (`crates/eval/src/judges/cli.rs`, one `Provider` variant per CLI
holding its command, environment, cleanup, and answer parsing). On a provider, the experiment
creates one warm environment per CLI from an environment definition with that CLI installed, whose
network allows only the CLI's API hosts and whose secrets hold its login, and `snapshot`s it. Each
call then runs in a new environment created from that snapshot: `put` the prompt and the isolated
`HOME`'s files, `exec` the same command line it runs locally, `get` the answer and the transcript
(for draft calls, which keep ATIF transcripts), then `delete`. The answer parsing and transcript
conversion stay on the Mac, unchanged. A judge call is short, so a provider's create time is most
of its cost; whether judges move by default is decided after measuring (2.8 seconds to ready on
CoreWeave in the first check).

**Tool-using calls.** Today a step with `"tools": true` creates a warm Smol machine per provider and
skill folder, and runs each call in a copy-on-write branch of it
(`crates/golem/src/experiments/vm.rs`, `smol/machine.rs`). A `ProviderMachine` implements the same
`Machine` trait over the contract:

- the warm machine: `create` from the runtime's environment definition, with the skill folder
  `put` in read-only and the model's API hosts as the network allowlist, then `snapshot`;
- each call: `create` from that snapshot, `put` the item's files into `/in`, `exec` Devin with its
  login as a secret, `get` `/out/answer.json`, then `delete`;
- the experiment's end: `delete` the warm machine and its snapshot.

Golem's checks of the runtime (`check_runtime`) call `initialize` and `check`, and require snapshots
and network allowlists. The daemon's startup sweep includes provider leftovers. An experiment's cost
estimate (`experiments/cost.rs`) adds sandbox time when its calls run on a provider.

### Phase 2: Whooper's reviews

The agent and everything it runs move; Whooper's round, GitHub reads, and posting stay on the Mac.
For a review configured to a provider, Whooper:

1. Prepares the inputs locally, as today: the clone fetch, the PR's `github.json`, the skills, the
   prompt, and the tool shims (`ask-read`, the `gh` that answers from `github.json`).
2. Creates the environment from the repo's environment definition (`[repos."org/name"] environment`),
   and `put`s a git bundle holding the head and merge-base commits, plus the inputs. The environment
   gets no GitHub credential: the agent reads GitHub only through Whooper's saved data, as today.
3. Runs the setup script there, then the steps, the agent with its login as a secret, and the
   teardown, each as `exec`, streaming output to the run's logs and watchdog.
4. `get`s the run folder's results back (findings, overview, logs, transcripts), then `delete`s the
   environment.

For example-org/example-monorepo, the environment needs Flox, Go, Bun, and MySQL and ClickHouse as `services` instead
of Docker inside the sandbox. Its Go module downloads need a credential where today they use Matt's
login: a read-only GitHub token, as a setup-only secret (see Secrets), so setup runs in its own
environment and the agent's environment, made from setup's snapshot, never holds it. Matt chose to
start with this and see what problems it hits; a prebuilt image holding the modules is the fallback.
Asks and swarms stay local unless configured otherwise.

### Phase 3: Prompting Time's chats

A chat configured to a provider runs its agent CLI in an environment with a long-lived `exec` whose
stdin stays open, carrying the same event stream the CLI writes locally today. The chat's worktree
lives in the environment; the window's file views and diffs read through `get`. Pushing a branch
from the environment needs a GitHub credential, which conflicts with keeping credentials out of
environments; this phase gets its own design once phases 1 and 2 have run.

### Testing

- The conformance suite runs any provider through every method and error kind. It runs against the
  `fake` provider in each product's CI, and against `coreweave` by hand with a live account, on
  every SDK bump.
- Each product's tests use the `fake` provider, as they fake `gh`, `claude`, and `devin` today.

## Left to the builder

- The system's name, the config path, and the repository the contract and providers live in.
- The exact JSON Schema of each method, and the conformance suite's layout.
- How Prompting Time installs providers, and whether its plugin manifest gains a provider kind or
  providers get a manifest of their own.
- Bundling and running the Node provider.
- Where Golem's and Whooper's environment definitions live in their configs.
