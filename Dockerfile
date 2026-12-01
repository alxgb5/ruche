# syntax=docker/dockerfile:1
#
# Ruche in a container. NOT TESTED by its author (no Docker on the development host): read
# docs/docker.md before using it, in particular what `bubblewrap` needs from the container.
#
# Build (the runner version and its SHA-256 have no default on purpose: take both from the release
# notes of https://github.com/actions/runner/releases, for your platform):
#   docker build --build-arg RUNNER_VERSION=<x.y.z> --build-arg RUNNER_SHA256=<hash> -t ruche .

ARG RUST_IMAGE=rust:1-bookworm
ARG RUNTIME_IMAGE=debian:bookworm-slim

# ---- Ruche itself
FROM ${RUST_IMAGE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets
RUN cargo build --release --locked

# ---- The official runner, checked against the hash you give
FROM ${RUNTIME_IMAGE} AS runner
ARG RUNNER_VERSION
ARG RUNNER_SHA256
ARG RUNNER_ASSET_PATTERN=actions-runner-linux-x64-%s.tar.gz
RUN test -n "$RUNNER_VERSION" && test -n "$RUNNER_SHA256" \
    || { echo "set --build-arg RUNNER_VERSION and RUNNER_SHA256" >&2; exit 1; }
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl tar \
    && apt-get clean
RUN asset="$(printf "$RUNNER_ASSET_PATTERN" "$RUNNER_VERSION")" \
    && curl -fsSL -o /tmp/runner.tar.gz \
        "https://github.com/actions/runner/releases/download/v${RUNNER_VERSION}/${asset}" \
    && echo "${RUNNER_SHA256}  /tmp/runner.tar.gz" | sha256sum -c - \
    && mkdir /runner && tar -xzf /tmp/runner.tar.gz -C /runner && rm /tmp/runner.tar.gz

# ---- What runs
FROM ${RUNTIME_IMAGE}
# bubblewrap isolates each job; passt (pasta) gives it its own network; libicu and the others are
# what the official runner needs. Add what your jobs need (git, a toolchain) here.
RUN apt-get update && apt-get install -y --no-install-recommends \
        bubblewrap passt ca-certificates curl git libicu72 libssl3 zlib1g \
    && apt-get clean
ARG RUCHE_UID=10001
RUN useradd --uid "$RUCHE_UID" --create-home --shell /usr/sbin/nologin ruche \
    && mkdir -p /data /opt/ruche && chown ruche:ruche /data /opt/ruche
COPY --from=build /src/target/release/ruche /usr/local/bin/ruche
# The runner sits under a directory that Ruche owns: the updater exchanges directories next to it.
COPY --from=runner --chown=ruche:ruche /runner /opt/ruche/runner
USER ruche
# Everything else (addresses, limits, the sandbox) comes from RUCHE_* variables: see .env.example.
ENTRYPOINT ["/usr/local/bin/ruche"]
CMD ["run"]
