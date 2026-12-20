# Whooper asks on a provider: design

Status: draft for Matt's approval, 2026-12-18.

## Why

Whooper's reviews and swarms can run on an execution provider (CoreWeave). Asks, the conversations
about a review (questions, follow-ups, the capture conversation), still run only on the Mac. Matt
wants them on the provider too, without paying for a sandbox that sits idle between messages.

## Decisions (Matt, 2026-12-18)

- **A conversation's state is a file, not a sandbox.** After each answer the conversation's state
  is packed into a compressed archive that comes back to the Mac; the next message starts a fresh
  environment from the review's setup snapshot, unpacks the archive, and resumes. Nothing lives on
  the provider between messages: no idle sandbox, no per-message snapshot to clean up. (The same
  idea as `smol pack`, scoped to what a conversation needs.)
- **On a provider, asks run at `full`**, as reviews do there. The environment is the boundary: it
  holds only the agent's model login, reaches only the agent's own service (`review_network` is
  the only addition, and it is `off` for Matt's repos), and has no GitHub login and nothing of the
  Mac's. So Devin asks there run `devin -p` with resume, not the ACP session smart mode needs on
  the Mac, and eevee needs no ACP session on a provider.
- **The fix conversation stays on the Mac.** It pushes commits with Matt's git login, which never
  goes into a sandbox. `whooper ask --fixes` on a provider is refused, saying it runs locally.

## What the state archive holds

- The CLI's session for this conversation: Claude's project session file, Codex's session
  rollout, Devin's session, packed by eevee from the run's home (eevee additions, below).
- The ask workspace's changes (`ask_workspace.rs`): what the conversation did to `/workspace/head`
  and `/workspace/base`, as a binary `git diff` against the checkout plus its untracked files,
  stored beside the session archive as `<run>/asks/<n>.workspace.tar.zst`. A follow-up applies it
  over the snapshot's checkouts, so it finds the files as the last answer left them (builds and
  databases don't carry: the repo's `start` runs again each message).
- Never the login. eevee's pack leaves the CLI's login file out, and eevee's redaction strips the login's value
  from everything it reads back. A pack that would contain the login's value fails the answer
  (redaction is all or nothing), never sends a partial state.

The archive is `tar` + `zstd` (or `gzip` if the image lacks `zstd`), read back through eevee's
redaction like every output, under eevee's 64 MiB cap; a conversation past the cap fails its next
answer with a message saying so and starting a new session (`SESSION_LOST`). It lives beside the
ask's records, `<run>/asks/<n>.state.tar.zst`, one file per conversation, replaced after each
answer.

## Flow of one message on a provider

1. Whooper builds the ask's prompt as today.
2. eevee `run_once` on the provider, from the review's setup snapshot (`start_in`
   `/workspace/head`), with the session archive restored (`session`), the workspace patch mounted
   and applied by a `before` command, and the repo's `start` as a service, as reviews have; the CLI
   at `full` with `resume` naming the conversation's session.
3. After the CLI: eevee packs the session; an `after` command packs the workspace's changes; both
   come back through the redaction.
4. Whooper stores the archive and the answer, as it stores a local answer today.

A review with no setup snapshot left (deleted at the review's end) can't resume on the provider.
The review keeps its snapshot while its asks may continue: the snapshot is deleted when the review
is removed or cleaned (`whooper clean`), not at the review's end, and `whooper clean` reports
snapshots older than `[ask] provider_snapshot_days` (14 by default) and deletes them. A message
to a conversation whose snapshot is gone runs on the Mac instead, saying why.

## eevee additions

- **Session carry on a provider run** (`ProviderPlacement::session`): eevee restores a session
  archive into the CLI's home before the CLI starts and, after it, packs the CLI's session files
  (never its login file) into a new archive read back through the redaction. eevee knows where
  each CLI keeps its sessions and its login, so products don't. With it, `resume` and
  `keep_session` are allowed on a provider; without it they stay refused there.
- **After commands** (`RunSpec::after`): commands run in the environment after the CLI, under
  `unset "<secret>"` like before commands, their output only through the redaction. Whooper's
  pack of the workspace's changes (a `git diff --binary` plus untracked files, into a file named
  in `outputs`) runs as one.
- The input side needs nothing new: the archive and the workspace patch arrive as `mounts`, and a
  `before` command applies the patch.

## Costs and limits

- Each message waits for an environment to start: about 10–20 s measured on CoreWeave, plus the
  archive's put and read-back (a few MB).
- Swarms and reviews keep their placement rule (all on the Mac or all on the provider);
  `[whooper] ask` follows the same rule per review: a review that ran on the provider asks there.

## Tests

Whooper's fake provider, as the review and swarm provider tests use: a follow-up resumes from the
archive; the archive never holds the login (a fake secret value placed in the home is redacted
and fails the pack); `--fixes` on a provider is refused; a lost snapshot falls back to the Mac;
the archive cap. One live check on CoreWeave before pushing: a three-message conversation on a
review of one of Matt's public repos.
