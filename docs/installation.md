# Installation

> **Pre-release.** No stable version is published yet: build Ruche from source, or try a release
> candidate. Of the instructions for a release archive, the checksum step has been tried on a
> candidate; `gh attestation verify` has not, and no user has installed from an archive yet.

This page takes a Linux host from nothing to a first runner online. For a container, read
[Docker, Compose and Coolify](docker.md) instead (little tested).

## What you need

- A Linux x86-64 host and a normal user. Ruche needs no root at run time, no Docker and no systemd
  user session.
- [`bubblewrap`](https://github.com/containers/bubblewrap) (`bwrap`), with user namespaces allowed for
  normal users. Optionally [`passt`](https://passt.top/) (`pasta`), to give each job a network of its
  own. Installing these packages is the one step that may need an administrator
  (on Debian and Ubuntu: `sudo apt-get install bubblewrap passt`).
- The [official GitHub Actions runner](https://github.com/actions/runner/releases).
- A GitHub account that administers the repositories you want runners on.

## Get Ruche

### From source

With a recent stable Rust toolchain ([`rustup`](https://rustup.rs/)) and a C compiler:

```sh
git clone https://github.com/alxgb5/ruche && cd ruche
cargo build --release --locked     # the binary is target/release/ruche
```

### From a release

Download `ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz` (a static binary) and `SHA256SUMS` from the
releases page, then check them before you run anything:

```sh
sha256sum -c SHA256SUMS
gh attestation verify ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz --repo alxgb5/ruche
tar -xzf ruche-X.Y.Z-x86_64-unknown-linux-musl.tar.gz
```

The attestation says that the file came out of this repository's release workflow. It is not a
signature of the maintainer ([releases](releasing.md)).

## Get the runner

Download the Linux x64 archive of the official runner, compare its SHA-256 with the one in the release
notes, and extract it in a directory of its own. Ruche starts it from there: do not run its
`config.sh` for the `jit` mode.

## Configure

Every setting is a `RUCHE_*` environment variable ([configuration reference](configuration.md)). Keep
them in one file that only you can read:

```sh
install -m 600 /dev/null ruche.env     # an empty file, mode 600
```

Put in it the complete example below, for the recommended `jit` mode with a token, the web page on
loopback and `bwrap` sharing the host network. Do not start from a copy of `.env.example`: it
documents every variable, with placeholder values that Ruche refuses. Adapt the paths and **the list of system directories to the host**:
every entry must exist. A runner that cannot start inside the sandbox makes Ruche say why at start.
This set passes `ruche check-config` and the start-up self-test on an x86-64 Ubuntu, where `/lib64`
exists.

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

The token is a [fine-grained token](https://github.com/settings/personal-access-tokens) limited to your
repositories, with *Administration: read and write* and *Actions: read*. Put it alone in the file
`RUCHE_GITHUB_TOKEN_FILE` names, with mode 600. To use a GitHub App of your own instead of a token,
see [GitHub connection](github-connection.md).

With `RUCHE_SANDBOX_NET=host` a job can reach services on the host's loopback. Once `pasta` is
installed, prefer `RUCHE_SANDBOX_NET=pasta`. It cuts off the loopback only, not your local network
([network with pasta](operations.md#network-with-pasta)).

## Check and start

```sh
RUCHE_ENV_FILE=ruche.env target/release/ruche check-config   # names every problem, never a secret
RUCHE_ENV_FILE=ruche.env target/release/ruche run
```

From a release archive the binary is `./ruche` in the extracted directory.

With no `RUCHE_UI_PASSWORD`, Ruche prints a one-time **setup code** on its console. Open
<http://127.0.0.1:8080>, enter the code and choose your password
([first setup](first-setup.md)). On a remote host, reach the page through an SSH tunnel
(`ssh -L 8080:127.0.0.1:8080 <user>@<host>`) rather than publishing it.

Then connect a repository in the page. A runner shows as *idle* once it waits for jobs, and a workflow
selects it with the labels you chose:

```yaml
jobs:
  test:
    runs-on: [self-hosted, linux]
```

Use self-hosted runners for private repositories, or for public ones only with approval required for
outside contributors: a job runs the code of your workflows on your machine.

## Keep it running

Ruche stays in the foreground. To restart it after a reboot or a crash, two lines of your crontab are
enough ([running Ruche](operations.md#surviving-a-reboot-or-a-crash-user-crontab)).

## Upgrade

Stop Ruche, copy its data directory, replace the binary, start it again
([state files and upgrades](state-formats.md)).

## Uninstall

1. Disconnect the repositories in the web page.
2. Stop Ruche (`SIGTERM`) and remove the crontab lines.
3. Delete the data directory, the env file and the token file.
4. On GitHub, revoke the token, or delete the GitHub App you created.
