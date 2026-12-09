<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <img alt="Ruche: supervise your self-hosted GitHub Actions runners" src="docs/assets/banner-light.svg" width="100%">
  </picture>
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg"></a>
  <img alt="Rust 1.88 or newer" src="https://img.shields.io/badge/rust-1.88%2B-orange.svg">
  <img alt="Platform: Linux" src="https://img.shields.io/badge/platform-linux-lightgrey.svg">
  <img alt="Status: first release" src="https://img.shields.io/badge/status-first%20release-blue.svg">
</p>

# Ruche

Ruche is a small, fast supervisor, written in Rust, for **self-hosted GitHub Actions runners**.
The runners are the bees, Ruche is the hive: it registers them on your repositories through the GitHub
API, runs each job in a sandbox, keeps them alive, limits what they use, and offers a small web UI
to see and drive it all. It keeps the **official runner** (it never reimplements it) and idles at a
few megabytes of memory.

> **Status: first release (0.1.0).** What is still open is listed in `docs/security-review.md`. The gate
> `scripts/check.sh` runs on every pull request and on `main`. It is built and reviewed milestone by
> milestone (`SPEC.md` §11). Read "What is and is not proven" below before you
> rely on it.

## Why Ruche

GitHub-hosted runners are convenient and metered; the official self-hosted runner is free to run on
your own machine, but you then register it, keep it alive, isolate it, limit it and update it
yourself. Ruche does that housekeeping for **one Linux host, as a normal user, with no root, no
Docker and no systemd user session required**, in one binary of about 4 MB that uses about 5 MB of
memory at idle.

It is not a fleet manager: if you run Kubernetes, a controller made for it fits better. Ruche targets
the person with one machine (a home server, a small VPS) who wants disposable, sandboxed runners.

## What it does

- **Just-in-time runners (`jit`, recommended)**: one disposable runner per job, created through the
  API, deleted when its job ends, directories wiped. Or **one runner you configured yourself
  (`persistent`)**, supervised and restarted.
- **Isolation**: each runner and its jobs run in a `bubblewrap` sandbox (read-only system, cleared
  environment, only their own directories writable, optional private network with `pasta`).
- **Resource care**: niceness, I/O priority, CPU cores, a memory guard that pauses jobs when RAM is
  low, a job time limit, restart with backoff, clean shutdown.
- **Web UI**: your repositories, connect or disconnect runners, live states, runner output, restart,
  light and dark. Server-rendered, no external resource, strict CSP. A **settings screen** edits the
  load and limits (labels, idle runners, limits, delays...) and keeps them in the data directory; the
  environment always wins and is shown read only, and nothing that decides what runs, is mounted or
  opened can be edited there (`docs/first-setup.md`). A **Getting started** list takes a new
  installation from the password to a first runner online.
- **GitHub connection without a token in a file**: create your own GitHub App from the UI and sign in
  (`docs/github-connection.md`), or give a fine-grained token.
- **Prepare CI** (on request): shows which jobs of a repository could move to your runners, by changing
  `runs-on` only; with optional rights it opens a draft pull request. It never merges
  ([details](docs/github-connection.md#prepare-ci)).
- **Runner updates** (opt-in): newer official releases are checked against the SHA-256 in the release
  notes and installed.

## How it works

```mermaid
flowchart LR
  admin(["Your browser"]) -->|HTTP| ruche["ruche: one process"]
  ruche -->|HTTPS| gh[("GitHub")]
  ruche -->|"bwrap, pasta"| runner["official runner and its jobs"]
  runner -->|HTTPS| gh
```

The four diagrams of `docs/architecture.md` (overview, connecting GitHub, the life of a disposable
runner, the sandbox) show the rest.

## What you need

- A Linux x86-64 host, a normal user, no root needed at run time. 8 GB of RAM is plenty.
- [`bubblewrap`](https://github.com/containers/bubblewrap) (`bwrap`) with user namespaces allowed, and
  optionally [`passt`](https://passt.top/) (`pasta`) for a private job network.
- The **official runner**, extracted in a directory:
  `https://github.com/actions/runner/releases` (check the archive's SHA-256 against the release notes).
- A GitHub account that administers the repositories you want runners on.
- To build: a recent stable Rust toolchain (`rustup`).

## Quick start

```sh
git clone https://github.com/alxgb5/ruche && cd ruche
cargo build --release          # the binary is target/release/ruche
install -m 600 /dev/null ruche.env   # your settings; .env.example documents every RUCHE_* variable
```

Fill `ruche.env` (do not copy `.env.example`: its placeholder values are refused). A complete example for `jit` mode with a token, the UI on loopback and `bwrap`
(adapt the paths and **the list of system directories to the host**: every entry must exist, and a
runner that cannot start inside the sandbox stops Ruche at start with the reason; the set below
passes `ruche check-config` and the start-up self-test on an x86-64 Ubuntu, where `/lib64` exists):

```sh
RUCHE_MODE=jit
RUCHE_DATA_DIR=/path/to/ruche/data
RUCHE_LOG_LEVEL=info
RUCHE_SHUTDOWN_GRACE_SECS=30
RUCHE_RESTART_BACKOFF_MIN_SECS=2
RUCHE_RESTART_BACKOFF_MAX_SECS=300
RUCHE_RUNNER_DIR=/path/to/actions-runner
RUCHE_RUNNER_ENTRYPOINT=bin/Runner.Listener
RUCHE_RUNNER_ARGS=run
RUCHE_RUNNER_CHECK_ARGS=--version
RUCHE_RUNNER_NAME_PREFIX=myhive-
RUCHE_RUNNER_LABELS=self-hosted,linux
RUCHE_SANDBOX=bwrap
RUCHE_BWRAP_PATH=/usr/bin/bwrap
RUCHE_SANDBOX_NET=host
RUCHE_SANDBOX_RO_BINDS=/usr,/lib,/lib64,/bin,/etc
RUCHE_SANDBOX_PATH=/usr/local/bin:/usr/bin:/bin
RUCHE_GITHUB_AUTH=token
RUCHE_GITHUB_TOKEN_FILE=/path/to/ruche/token
RUCHE_GITHUB_API_URL=https://api.github.com
RUCHE_GITHUB_API_VERSION=2022-11-28
RUCHE_GITHUB_HTTP_TIMEOUT_SECS=20
RUCHE_GITHUB_REPO_LIST_TTL_SECS=300
RUCHE_GITHUB_RUNNER_GROUP_ID=1
RUCHE_POLL_INTERVAL_SECS=20
RUCHE_IDLE_RUNNERS=1
RUCHE_MAX_CONCURRENT_JOBS=2
RUCHE_BIND_ADDR=127.0.0.1:8080
RUCHE_UI_SESSION_TTL_SECS=28800
RUCHE_UI_LOGIN_MAX_FAILURES=5
RUCHE_UI_LOGIN_LOCK_SECS=300
RUCHE_UI_SSE_KEEPALIVE_SECS=15
RUCHE_UI_SSE_MAX_STREAMS=8
RUCHE_LOG_BUFFER_LINES=200
RUCHE_PASSWORD_HASH_ITERATIONS=600000
```

Then:

```sh
RUCHE_ENV_FILE=ruche.env target/release/ruche check-config   # names every problem, never a secret
RUCHE_ENV_FILE=ruche.env target/release/ruche run
```

With no `RUCHE_UI_PASSWORD`, Ruche prints a one-time **setup code** on its console; open
<http://127.0.0.1:8080>, enter the code and choose your password (`docs/first-setup.md`). Then connect
a repository: a runner is online in seconds and your workflow's `runs-on` labels (`self-hosted`,
`linux`, ...) select it. Ruche refuses to start with a message naming any variable that is missing.

Step by step, with an uninstall: [installation](docs/installation.md). Every variable:
[configuration reference](docs/configuration.md).

Next steps: `docs/operations.md` (cron lines to survive a reboot, reload, limits, `pasta`, supervising
an existing runner, updates), `docs/github-connection.md` (create your own GitHub App instead of a
token), `docs/docker.md` (Docker, Compose, Coolify).

## Configuration

**Everything is an environment variable (`RUCHE_*`), documented in `.env.example`, and nothing is
hardcoded** (no path, URL, name, label or limit in the source; a check fails the build if one
appears). Required variables are required: Ruche does not guess. Everything that decides what Ruche
runs, mounts or limits comes from the environment only. Credentials and identity (the UI password,
a GitHub token, a GitHub App's identity) can also be entered in the UI: they are kept only in an
encrypted store in the data directory, never shown again, and a variable always wins.

## Security notes

A self-hosted runner executes the code of your workflows. Use it for private repositories, or for
public ones only with approval for outside contributors. Prefer a dedicated machine and a dedicated
user. Sandboxing reduces the risk, it does not remove it. The full threat model and what is checked
is in `SPEC.md` §8 and `docs/security-review.md`. Known limits, stated rather than hidden:

- With `RUCHE_SANDBOX_NET=host` a job can reach services on the host's loopback (use `pasta`).
- `pasta` cuts off the loopback only: a job still reaches the local network, other containers of the
  same Docker network and the cloud metadata address. Give Ruche a network with nothing else on it
  and connect repositories you trust.
- In `persistent` mode a job can read the runner's own credential files (use `jit`, which has none).
- A key kept next to the data protects the encrypted store against a copy of the file only.
- Nobody can promise that a sandbox escape does not exist: keep `bwrap` and the kernel updated.

## What is and is not proven

`docs/acceptance.md` lists each acceptance criterion with the test or run that shows it and what was
not shown (for example: the renewal of the GitHub token after several hours has only been exercised
against a mock, and the Docker deployment is little tested). Please read it before trusting a claim.

## Roadmap

Done (milestones M0 to M5, see `SPEC.md` §11): specification, configuration and checks, repository
list, connect and disconnect with just-in-time runners, supervision (limits, memory guard, reload,
start-up self-test, `persistent` mode), live UI, runner updater, GitHub App connection, settings and
first setup, redesign, documentation.

Known open items of 0.1.0, not closed by this release: a proven Docker and Coolify deployment, an independent review of what changed
since the last one, a real renewal of the GitHub token, and a fuzzing run of the parsers (`docs/security-review.md`). Changes are listed
in [`CHANGELOG.md`](CHANGELOG.md); what a new version does with your data is in
[state files and upgrades](docs/state-formats.md). Ideas not planned: scaling from webhooks,
organization-level runners.

## Contributing

Issues and pull requests are welcome: see `CONTRIBUTING.md` (how to build, the gate, the rules),
`CODE_OF_CONDUCT.md`, and `SECURITY.md` for vulnerabilities (please report those privately).

## Developing

`scripts/check.sh` is the gate (run locally and by CI): format, clippy with warnings as errors, the tests, and
checks that no value is hardcoded, that every variable is documented, that no personal data or secret
is in the tree, that idle memory and the first page stay within budget, and a run of the release
binary through start, reload, lock, shutdown and the setup. Real-GitHub runs are opt-in scripts
(`scripts/e2e-real-*.sh`) that take a throwaway repository and a token from variables.

## Tests

```bash
mkdir -p .tmp && TMPDIR="$PWD/.tmp" cargo test -j 2          # everything that needs no account
TMPDIR="$PWD/.tmp" cargo test -j 2 --lib -- updater::        # one module while you work on it
TMPDIR="$PWD/.tmp" cargo test -j 2 --test log                # the logger, in a program of its own
scripts/check.sh                                             # the whole gate, before a pull request
scripts/coverage.sh                                          # optional: line coverage per file
```

| Where | What it covers |
|---|---|
| `src/<module>/tests.rs` | Each module: configuration, sandbox command line and `sandbox-exec`, runners, first install and updates, GitHub client and connection (against a local mock), encrypted store, web routes and settings. |
| `tests/log.rs` | The process-wide logger: level, secrets hidden. |
| `tests/real_github.rs` | Real GitHub API, ignored by default (see the head of the file). |
| `scripts/check-*.sh` | The release binary (start, reload, lock, memory) and the repository rules. |

The tests need Linux, `bash` and `/bin/sh`, and no network, account or real `bwrap`: GitHub is a
local mock and the sandbox program a stand-in. So they do not prove that a real sandbox isolates or
that the real GitHub answers as the mock does (`docs/acceptance.md`). Temporary directories come from
`src/testutil.rs`, which removes them; keep it that way, and never signal a process a test did not
start.

## License

MIT, see `LICENSE`.
