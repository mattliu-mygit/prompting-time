# The cloud instance's image: prompting-time-server, Node with eevee's CoreWeave provider and
# pt-cloud, git, gh, claude and devin for the logins it runs, and claude and codex for the tasks'
# sandboxes made from it. It holds no secrets: CoreWeave sets them from Forge when it starts the
# sandbox. Build from the repository root:
#   docker build -f deploy/Dockerfile .
# deploy/deploy.sh builds it for linux/amd64, which CoreWeave runs, and pushes it. Behind a proxy
# that re-signs TLS, add `--secret id=build-ca,src=<pem>` (see deploy/build-ca.sh).

# The Rust toolchain rust-toolchain.toml names, on the Debian release the runtime image uses.
ARG RUST_IMAGE=rust:1.98.1-trixie
ARG NODE_IMAGE=node:24.12.0-trixie-slim

FROM ${RUST_IMAGE} AS server
COPY deploy/build-ca.sh /usr/local/share/build-ca.sh
WORKDIR /src
COPY . .
RUN --mount=type=secret,id=build-ca --mount=type=tmpfs,target=/run/build-ca \
    . /usr/local/share/build-ca.sh \
 && cargo build --release --locked -p prompting-time-server \
 && cp target/release/prompting-time-server /usr/local/bin/

# eevee's CoreWeave provider at the rev crates/prompting-time-core/Cargo.toml pins, laid out as
# its release archive is: provider.json, bin/ and dist/.
FROM ${NODE_IMAGE} AS provider
ARG EEVEE_REV=5c850fb3e48e33e9fc2604d48b47708fedd0e5fc
COPY deploy/build-ca.sh /usr/local/share/build-ca.sh
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git \
 && rm -rf /var/lib/apt/lists/*
RUN --mount=type=secret,id=build-ca --mount=type=tmpfs,target=/run/build-ca \
    . /usr/local/share/build-ca.sh \
 && git clone --filter=blob:none https://github.com/mattliu-mygit/rust-eevee /eevee \
 && git -C /eevee checkout --quiet "$EEVEE_REV"
WORKDIR /eevee/providers/coreweave
RUN --mount=type=secret,id=build-ca --mount=type=tmpfs,target=/run/build-ca \
    . /usr/local/share/build-ca.sh \
 && npm ci --no-audit --no-fund --loglevel=error && npm run --silent build \
 && mkdir -p /out/coreweave && cp -R provider.json bin dist /out/coreweave/

# pt-cloud, which the server runs to snapshot and replace its own sandbox, built from the pnpm
# workspace with only its own dependencies.
FROM ${NODE_IMAGE} AS pt-cloud
COPY deploy/build-ca.sh /usr/local/share/build-ca.sh
WORKDIR /src
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY tools/pt-cloud tools/pt-cloud
RUN --mount=type=secret,id=build-ca --mount=type=tmpfs,target=/run/build-ca \
    . /usr/local/share/build-ca.sh \
 && npx --yes pnpm@11.19.0 install --frozen-lockfile --filter pt-cloud \
 && npx --yes pnpm@11.19.0 --dir tools/pt-cloud run build

FROM ${NODE_IMAGE}
# The CLI versions the Mac runs, so a session moves between the two without a format change.
ARG GH_VERSION=2.102.0
ARG CLAUDE_VERSION=2.1.314
ARG DEVIN_VERSION=3000.11.234
ARG CODEX_VERSION=0.162.1
ARG TARGETARCH
COPY deploy/build-ca.sh /usr/local/share/build-ca.sh
# util-linux's setpriv and perl-base's Perl are how each plugin runs as a user of its own (eevee's
# `user::as_user`); the base image has both, and naming them keeps them.
# The image is also what each cloud task's sandbox is made from (prompting-time-server's
# `sandboxes`): eevee's session there runs as root, switches the agent to a user of its own with
# setpriv, id and chown, and passes its output through a Perl redactor that needs `perl`'s
# JSON::PP, which perl-base lacks.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl git perl perl-base procps tar \
      tini util-linux \
 && rm -rf /var/lib/apt/lists/*
RUN --mount=type=secret,id=build-ca --mount=type=tmpfs,target=/run/build-ca \
    . /usr/local/share/build-ca.sh \
 && arch="${TARGETARCH:-$(dpkg --print-architecture)}" \
 && curl -fsSL "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_linux_${arch}.tar.gz" \
    | tar -xz -C /tmp \
 && mv "/tmp/gh_${GH_VERSION}_linux_${arch}/bin/gh" /usr/local/bin/gh \
 && rm -rf "/tmp/gh_${GH_VERSION}_linux_${arch}"
RUN --mount=type=secret,id=build-ca --mount=type=tmpfs,target=/run/build-ca \
    . /usr/local/share/build-ca.sh \
 && npm install -g --no-audit --no-fund --loglevel=error \
      "@anthropic-ai/claude-code@${CLAUDE_VERSION}" "devin@${DEVIN_VERSION}" \
      "@openai/codex@${CODEX_VERSION}" \
 && npm cache clean --force
COPY --from=provider /out/coreweave /opt/eevee/providers/coreweave
COPY --from=pt-cloud /src/tools/pt-cloud/dist/pt-cloud.mjs /opt/pt-cloud/pt-cloud.mjs
COPY deploy/sandbox.args /opt/pt-cloud/sandbox.args
COPY --from=server /usr/local/bin/prompting-time-server /usr/local/bin/prompting-time-server

# PT_CLOUD and PT_SANDBOX_ARGS turn on the server's hourly snapshots and self-replacement (with
# CW_SANDBOX_ID, which CoreWeave sets); PT_IMAGE, this image's own reference, which deploy/deploy.sh
# passes, is what a day-28 successor runs.
ARG PT_IMAGE=
# Everything the instance keeps is under /data, the folder CoreWeave's snapshots capture: its
# database, config and transcripts, plugins' state, and eevee's execution settings and providers.
# eevee reads providers from one folder, so each start copies the image's own, in
# PT_BUILTIN_PROVIDERS, beside those installed from Settings, unless one there has the name. Its
# clones of repos and plugins' caches, which are made again when missing, are under
# /var/cache/prompting-time. The server runs as root, which each plugin's user needs
# (prompting-time-core's plugins/user.rs).
ENV EEVEE_PROVIDERS_HOME=/data/eevee/providers \
    PT_BUILTIN_PROVIDERS=/opt/eevee/providers \
    EEVEE_CONFIG=/data/eevee/config.toml \
    XDG_STATE_HOME=/data/state \
    PT_CLOUD=/opt/pt-cloud/pt-cloud.mjs \
    PT_SANDBOX_ARGS=/opt/pt-cloud/sandbox.args \
    PT_IMAGE=${PT_IMAGE}
EXPOSE 8443
# tini runs as PID 1 and reaps the processes left to it, such as a plugin's that a per-uid stop
# orphaned, which the server, reaping only its own children, would leave as zombies. It passes
# signals on to the server and exits with its status, so exit 0 still completes the sandbox.
# pt-cloud gives its container no command, so CoreWeave runs this entrypoint with CMD.
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["prompting-time-server", "serve", "--data", "/data", "--listen", "0.0.0.0:8443"]
