#!/usr/bin/env bash
# Uploads deploy/sandbox.private.args, the hosts of your own the cloud instance reaches
# (deploy/sandbox.private.args.example), to the running instance tagged prompting-time, which keeps
# it as /data/deploy/sandbox.private.args and refuses any line but `--egress <host>` and comments:
#   deploy/push-private-args.sh
# The instance's copy is the one in effect: its next replacement, on day 28 or by
# `prompting-time-server upgrade`, starts the successor with those hosts; the running sandbox keeps
# the ones it started with. It needs Node 22 or later, tools/pt-cloud's dependencies installed, the
# Forge API key in WANDB_API_KEY or the Keychain item eevee.coreweave, and the instance's bearer
# token in the Keychain item the app reads, prompting-time.cloud / bearer-token.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
file="$root/deploy/sandbox.private.args"
tag=prompting-time

if [[ ! -f "$file" ]]; then
  echo "push-private-args: no $file; copy deploy/sandbox.private.args.example there" >&2
  exit 1
fi

npm --prefix "$root/tools/pt-cloud" run --silent build
found=$(node "$root/tools/pt-cloud/dist/pt-cloud.mjs" find --tag "$tag")
url=$(node -e 'process.stdout.write(JSON.parse(process.argv[1]).url.replace(/\/$/, ""))' "$found")
token=$(security find-generic-password -s prompting-time.cloud -a bearer-token -w)

# The token goes to curl on stdin, not in its arguments, which `ps` shows.
answer=$(printf 'Authorization: Bearer %s\n' "$token" |
  curl --silent --show-error --fail-with-body --max-time 60 -X PUT -H @- \
    --data-binary "@$file" "$url/private-args") || {
  echo "push-private-args: the instance at $url refused the upload: $answer" >&2
  exit 1
}
node -e '
  const { previous, hosts } = JSON.parse(process.argv[1]);
  const list = (names) => (names.length > 0 ? names.join(", ") : "none");
  console.log(`The instance had: ${list(previous)}`);
  console.log(`It now has: ${list(hosts)}`);
' "$answer"
echo "They take effect at the instance's next replacement (day 28, or prompting-time-server upgrade)."
