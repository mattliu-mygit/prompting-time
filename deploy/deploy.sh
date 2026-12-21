#!/usr/bin/env bash
# Starts the cloud instance on CoreWeave, once, by hand, from this Mac:
#   deploy/deploy.sh <version>
# It builds deploy/Dockerfile for linux/amd64, asks before pushing it to
# ghcr.io/mattliu-mygit/prompting-time-server:<version>, and starts the sandbox with pt-cloud. It
# needs docker (logged in to ghcr.io), Node 22 or later, tools/pt-cloud's dependencies installed,
# and the Forge API key in WANDB_API_KEY or the Keychain item eevee.coreweave.
#
# The secrets are Forge secrets read by name when the sandbox starts; none passes through here.
set -euo pipefail

if [[ $# -ne 1 || -z "$1" ]]; then
  echo "usage: deploy/deploy.sh <version>" >&2
  exit 2
fi
version=$1
root=$(cd "$(dirname "$0")/.." && pwd)
image="ghcr.io/mattliu-mygit/prompting-time-server:$version"
tag=prompting-time

secrets=(PT_BEARER_TOKEN PT_FORGE_KEY SLACK_APP_TOKEN SLACK_BOT_TOKEN SLACK_USER_TOKEN)
egress=(
  api.cwsandbox.com
  api.wandb.ai
  slack.com
  wss-primary.slack.com
  wss-backup.slack.com
  github.com
  api.github.com
  # The AI and Devin hosts are still to be settled: these are the ones eevee lets each CLI reach
  # (Cli::hosts), and logins may need more.
  api.anthropic.com
  api.devin.ai
  app.devin.ai
)

pt_cloud() {
  node "$root/tools/pt-cloud/dist/pt-cloud.mjs" "$@"
}

npm --prefix "$root/tools/pt-cloud" run --silent build

# One instance at a time: replacing a running one is `pt-cloud replace`'s job.
set +e
running=$(pt_cloud find --tag "$tag")
found=$?
set -e
case $found in
  0) echo "deploy: an instance tagged $tag is already running: $running" >&2; exit 1 ;;
  3) ;;
  *) exit "$found" ;;
esac

eevee_rev=$(sed -n 's/^eevee-sandbox = .*rev = "\([0-9a-f]*\)".*/\1/p' "$root/crates/prompting-time-core/Cargo.toml")
# The certificates this Mac trusts, so the build's downloads verify through a proxy that
# re-signs TLS (deploy/build-ca.sh). They're public certificates, and no image layer keeps them.
build_ca=$(mktemp)
trap 'rm -f "$build_ca"' EXIT
security find-certificate -a -p /Library/Keychains/System.keychain \
  /System/Library/Keychains/SystemRootCertificates.keychain > "$build_ca"
docker build --platform linux/amd64 --build-arg "EEVEE_REV=$eevee_rev" \
  --secret "id=build-ca,src=$build_ca" -f "$root/deploy/Dockerfile" -t "$image" "$root"

read -r -p "Push $image to ghcr.io? [y/N] " answer
if [[ "$answer" != "y" && "$answer" != "Y" ]]; then
  echo "deploy: not pushed; nothing started" >&2
  exit 1
fi
docker push "$image"

arguments=(deploy --image "$image" --tag "$tag" --port 8443 --data /data)
for secret in "${secrets[@]}"; do arguments+=(--secret "$secret"); done
for host in "${egress[@]}"; do arguments+=(--egress "$host"); done
pt_cloud "${arguments[@]}"
