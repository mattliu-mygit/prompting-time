# pt-cloud

Starts, finds, snapshots, replaces and deletes a long-running service's sandbox on CoreWeave, and
deletes its snapshots, through CoreWeave's SDK `@coreweave/cwsandbox` (the version eevee's CoreWeave
provider uses). Nothing about Prompting Time is inside it: the image, tag, port, data folder,
secrets and egress are all arguments.

```sh
pt-cloud deploy --image REF --tag TAG --port PORT --data DIR [--secret NAME]... [--egress HOST]...
  → {"sandbox_id": "...", "url": "https://..."}
pt-cloud find --tag TAG
  → {"sandbox_id": "...", "url": "https://..."}, or exit 3 when none is running
pt-cloud snapshot --sandbox ID
  → {"snapshot_id": "..."}
pt-cloud replace --from ID --image REF --tag TAG --port PORT --data DIR [--secret NAME]... [--egress HOST]...
                 [--snapshot-file PATH] [--successor-file PATH]
  → {"sandbox_id": "...", "url": "https://..."}
pt-cloud delete --sandbox ID
  → {"deleted": "..."}
pt-cloud snapshot-delete --snapshot ID
  → {"deleted": "..."}
```

- `deploy` runs the image's own command in one container, with an open HTTPS endpoint on `PORT`
  (the service checks its own credential), `DIR` as the file-system snapshot mount, each secret
  from the Forge store by name, HTTPS egress to each host only, the tag, and CoreWeave's longest
  lifetime, 30 days. It waits until the sandbox runs; the SDK stops one that doesn't start.
- `find` answers the running sandbox with the tag, the newest when two run.
- `snapshot` snapshots the sandbox's data folder (its file-system snapshot mount) and waits until
  CoreWeave has stored it. Snapshots outlive their sandbox.
- `replace` snapshots `ID`'s data folder, starts a successor as `deploy` does with `DIR` restored
  from that snapshot and the variable `RESTORED_FROM_SNAPSHOT` naming it, and waits up to 5 minutes
  for `curl http://127.0.0.1:PORT/health` inside the successor to succeed, so the image needs
  `curl`. It checks from inside because the caller may be the old sandbox, whose egress reaches only
  the hosts it names. A successor that never passes is deleted. `ID` keeps running; ending it is the
  caller's. With `--successor-file`, it writes the successor's ID there as soon as CoreWeave creates
  it, so a caller that kills `replace` before it ends can `delete` the successor; with
  `--snapshot-file`, the snapshot's ID as soon as it's taken.
- `delete` deletes the sandbox, which may have stopped already.
- `snapshot-delete` deletes the snapshot, and succeeds when CoreWeave says it's gone already.
  CoreWeave lists snapshots only by the sandbox they came from, not by tag, so the caller keeps its
  own record of the ones it made.
- The Forge API key comes from `WANDB_API_KEY`, else the Keychain item eevee's provider stores
  (service `eevee.coreweave`, account `forge-api-key`).
- Exit codes: 0, 1 when CoreWeave refuses or fails, 2 for a usage error, 3 when `find` finds none.

`pnpm --dir tools/pt-cloud build` bundles it, SDK included, into `dist/pt-cloud.mjs`, which runs with
Node 22 or later and nothing else. The Mac app ships that file as a resource and runs `find`; the
cloud instance's image holds it and runs `snapshot` and `replace` on itself.
Tests (`vitest run`) replace the SDK's client with a stand-in; none calls CoreWeave.
