# pt-cloud

Starts and finds a long-running service's sandbox on CoreWeave, through CoreWeave's SDK
`@coreweave/cwsandbox` (the version eevee's CoreWeave provider uses). Nothing about Prompting Time is
inside it: the image, tag, port, data folder, secrets and egress are all arguments.

```sh
pt-cloud deploy --image REF --tag TAG --port PORT --data DIR [--secret NAME]... [--egress HOST]...
  → {"sandbox_id": "...", "url": "https://..."}
pt-cloud find --tag TAG
  → {"sandbox_id": "...", "url": "https://..."}, or exit 3 when none is running
```

- `deploy` runs the image's own command in one container, with an open HTTPS endpoint on `PORT`
  (the service checks its own credential), `DIR` as the file-system snapshot mount, each secret
  from the Forge store by name, HTTPS egress to each host only, the tag, and CoreWeave's longest
  lifetime, 30 days. It waits until the sandbox runs; the SDK stops one that doesn't start.
- `find` answers the running sandbox with the tag, the newest when two run.
- The Forge API key comes from `WANDB_API_KEY`, else the Keychain item eevee's provider stores
  (service `eevee.coreweave`, account `forge-api-key`).
- Exit codes: 0, 1 when CoreWeave refuses or fails, 2 for a usage error, 3 when `find` finds none.

`pnpm --dir tools/pt-cloud build` bundles it, SDK included, into `dist/pt-cloud.mjs`, which runs with
Node 22 or later and nothing else. The Mac app ships that file as a resource and runs `find`.
Tests (`vitest run`) replace the SDK's client with a stand-in; none calls CoreWeave.
