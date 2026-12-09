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

# The base images are pinned by digest, so that a release can be rebuilt from the same ones;
# Dependabot proposes the updates. Debian 13 (trixie) at least for the runtime: its passt (2025)
# gives the program it starts a /proc of its new PID namespace. Debian 12's does not, and bwrap then
# fails inside a container with "open /proc/2/ns/ns failed" (see docs/docker.md).
FROM rust:1.100.1-bookworm@sha256:49b7b30d7c9511319995d1d5f6ad7a1859588064d6d8cb67dac487c548d71d86 AS rust-base
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS runtime-base

# ---- Ruche itself
FROM rust-base AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets
RUN cargo build --release --locked

# ---- The official runner, only when you give a version and its hash (checked against it)
FROM runtime-base AS runner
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
FROM runtime-base
# bubblewrap isolates each job; passt (pasta) gives it its own network; libicu and the others are
# what the official runner needs. Add what your jobs need (git, a toolchain) here.
RUN apt-get update && apt-get install -y --no-install-recommends \
        bubblewrap passt ca-certificates curl git libicu76 libssl3t64 zlib1g \
    && apt-get clean
# Optional, off by default (about 630 MB more): what jobs need to compile native code and to run a
# headless Chromium that a tool such as Playwright downloads without installing system packages
# itself (a job has no root). Turn it on with CI_TOOLS=true (compose: IMAGE_CI_TOOLS=true).
# The libraries are the Debian 13 lists of Playwright for Chromium (its libraries, then its fonts
# and virtual screen).
ARG CI_TOOLS=false
ARG CI_BUILD_PACKAGES="build-essential pkg-config python3 unzip xz-utils"
ARG CI_BROWSER_PACKAGES="libasound2t64 libatk-bridge2.0-0t64 libatk1.0-0t64 libatspi2.0-0t64 \
    libcairo2 libcups2t64 libdbus-1-3 libdrm2 libgbm1 libglib2.0-0t64 libnspr4 libnss3 \
    libpango-1.0-0 libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 libxkbcommon0 \
    libxrandr2 \
    xvfb fonts-noto-color-emoji fonts-unifont libfontconfig1 libfreetype6 xfonts-scalable \
    fonts-liberation fonts-ipafont-gothic fonts-wqy-zenhei fonts-tlwg-loma-otf fonts-freefont-ttf"
RUN case "$CI_TOOLS" in \
      true) apt-get update \
            && apt-get install -y --no-install-recommends $CI_BUILD_PACKAGES $CI_BROWSER_PACKAGES \
            && apt-get clean ;; \
      false|"") ;; \
      *) echo "CI_TOOLS must be true or false, not: $CI_TOOLS" >&2; exit 1 ;; \
    esac
ARG RUCHE_UID=10001
RUN useradd --uid "$RUCHE_UID" --create-home --shell /usr/sbin/nologin ruche \
    && mkdir -p /data /opt/ruche/runner /toolcache && chown -R ruche:ruche /data /opt/ruche /toolcache
COPY --from=build /src/target/release/ruche /usr/local/bin/ruche
# The runner sits under a directory that Ruche owns (the updater exchanges directories next to it).
# It is empty unless a runner was baked in; the ruche-runner volume mounted on /opt/ruche keeps it.
COPY --from=runner --chown=ruche:ruche /runner /opt/ruche/runner
USER ruche
# Everything else (addresses, limits, the sandbox) comes from RUCHE_* variables: see .env.example.
ENTRYPOINT ["/usr/local/bin/ruche"]
CMD ["run"]
