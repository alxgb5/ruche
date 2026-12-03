# syntax=docker/dockerfile:1
#
# Ruche in a container. NOT TESTED by its author (no Docker on the development host): read
# docs/docker.md before using it, in particular what `bubblewrap` needs from the container.
#
# Build: `docker build -t ruche .` (or `docker compose build`). The image holds NO runner by default:
# Ruche installs the official one at its first start and keeps it current (docs/docker.md). To bake
# one in instead, take its version and the SHA-256 of its archive from the release notes of
# https://github.com/actions/runner/releases (for your platform) and give both:
#   docker build --build-arg RUNNER_VERSION=<x.y.z> --build-arg RUNNER_SHA256=<hash> -t ruche .

ARG RUST_IMAGE=rust:1-bookworm
# Debian 13 (trixie) at least: its passt (2025) gives the program it starts a /proc of its new PID
# namespace. Debian 12's does not, and bwrap then fails inside a container with
# "open /proc/2/ns/ns failed" (see docs/docker.md).
ARG RUNTIME_IMAGE=debian:trixie-slim

# ---- Ruche itself
FROM ${RUST_IMAGE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets
RUN cargo build --release --locked

# ---- The official runner, only when you give a version and its hash (checked against it)
FROM ${RUNTIME_IMAGE} AS runner
ARG RUNNER_VERSION=
ARG RUNNER_SHA256=
ARG RUNNER_ASSET_PATTERN=actions-runner-linux-x64-%s.tar.gz
RUN mkdir /runner
RUN if [ -n "$RUNNER_VERSION$RUNNER_SHA256" ]; then \
      test -n "$RUNNER_VERSION" && test -n "$RUNNER_SHA256" \
        || { echo "give both --build-arg RUNNER_VERSION and RUNNER_SHA256, or neither" >&2; exit 1; }; \
      apt-get update && apt-get install -y --no-install-recommends ca-certificates curl tar \
      && apt-get clean \
      && asset="$(printf "$RUNNER_ASSET_PATTERN" "$RUNNER_VERSION")" \
      && curl -fsSL -o /tmp/runner.tar.gz \
           "https://github.com/actions/runner/releases/download/v${RUNNER_VERSION}/${asset}" \
      && echo "${RUNNER_SHA256}  /tmp/runner.tar.gz" | sha256sum -c - \
      && tar -xzf /tmp/runner.tar.gz -C /runner && rm /tmp/runner.tar.gz; \
    fi

# ---- What runs
FROM ${RUNTIME_IMAGE}
# bubblewrap isolates each job; passt (pasta) gives it its own network; libicu and the others are
# what the official runner needs. Add what your jobs need (git, a toolchain) here.
RUN apt-get update && apt-get install -y --no-install-recommends \
        bubblewrap passt ca-certificates curl git libicu76 libssl3t64 zlib1g \
    && apt-get clean
ARG RUCHE_UID=10001
RUN useradd --uid "$RUCHE_UID" --create-home --shell /usr/sbin/nologin ruche \
    && mkdir -p /data /opt/ruche/runner && chown -R ruche:ruche /data /opt/ruche
COPY --from=build /src/target/release/ruche /usr/local/bin/ruche
# The runner sits under a directory that Ruche owns (the updater exchanges directories next to it).
# It is empty unless a runner was baked in; the ruche-runner volume mounted on /opt/ruche keeps it.
COPY --from=runner --chown=ruche:ruche /runner /opt/ruche/runner
USER ruche
# Everything else (addresses, limits, the sandbox) comes from RUCHE_* variables: see .env.example.
ENTRYPOINT ["/usr/local/bin/ruche"]
CMD ["run"]
