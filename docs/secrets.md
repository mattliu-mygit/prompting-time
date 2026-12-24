# Cloud secrets

What the cloud instance keeps about the secrets it uses, where their values come from, and what a
refresher script or a Mac's source must do. Forge holds every value; the cloud keeps one row per
secret, by its Forge name, and never a value. Settings → Cloud → Secrets shows the rows on each
connected Mac.

## Rows

A row has a name (capitals, digits and `_`, such as `EXAMPLE_TOKEN`), a source, an optional
schedule (at least an hour), when a value was last saved and when it expires, the last failure,
and what Matt was last told of it.

| Source | Its value comes from |
| --- | --- |
| Paste | A Mac's hidden field, saved to Forge through the cloud. |
| Sign-in | "sign in to claude, codex, devin or github" in Slack. |
| Mac command | A command a connected Mac runs without a shell: its output, trimmed, or the string at its JSON's field. |
| Mac Keychain | The generic password a connected Mac's Keychain holds with a service and account. |
| Cloud refresher | A script the cloud runs in a sandbox of its own (Refreshers). |
| Server | Set when the instance was deployed; read-only, listed with when the instance started. |

A secret is **due** once its schedule passed or Matt asked for a refresh, **stale** past its
expiry, or a day past due when no expiry is known, and **failing** once its last refresh failed.
Needs you lists each stale or failing secret; the Slack bot DMs Matt once per new stale or failing
state. A stale secret blocks nothing: a setup that needs it fails with the setup's own error.

Forge's secrets that no row manages are listed under "In Forge, not managed"; adopting one makes
it a pasted secret.

## A Mac's sources

A Mac runs a command or reads a Keychain item only after Matt approved that source on that Mac.
The Mac keeps its approvals, by the SHA-256 of the source as stored, which it computes itself, so a
changed source asks again; the cloud never learns them. Each time the secrets change, and every 15
minutes while connected, a Mac claims each due refresh it approved (a claim lasts 5 minutes, and a
second Mac's claim is refused meanwhile, and after it while the secret isn't due again), makes the value as eevee-env does for a setup secret, and
sends it to the cloud, which saves it to Forge. A source that fails records its reason, which never
holds the value.

"Manage it here", in "Sync environment files", turns a file's Mac-only setup secrets into such
rows, approved on this Mac, makes each once, and syncs the cloud's copy naming each by its Forge
name. The Mac's file keeps its sources.

## Refreshers

Every 15 minutes, and when Matt saves one or asks for a refresh, the cloud runs each due refresher:

- in a sandbox of its own, which reaches only the refresher's hosts and is deleted after it runs;
- with `sh -c <script>`, for up to 5 minutes;
- with the secret, and each companion it lists, as variables by Forge name.

It prints on standard output, at most 64 KiB:

```json
{"values": {"EXAMPLE_TOKEN": "…", "EXAMPLE_REFRESH": "…"}, "expires_in": 2592000}
```

On exit 0 the cloud saves each value to Forge, the secret's own with `expires_in` seconds of life
when given. A name that is neither the secret nor a companion it lists fails the refresh, saving
nothing. On another exit the first line of its standard error is kept as the failure, with every
value the instance knows blanked. What it prints is held in memory only, never logged.

Saving a refresher in Settings, after its whole script and hosts were shown, is the approval.
