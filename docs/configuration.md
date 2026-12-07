<!-- Generated from .env.example by scripts/config-reference.py. Do not edit by hand. -->

# Configuration reference

Ruche is configured with environment variables only, from the process environment or from the file
`RUCHE_ENV_FILE` names. Ruche has **no built-in default**: a value shown here as an example is a
suggestion from [`.env.example`](../.env.example). When a required variable is missing, Ruche does
not start and names it. `ruche check-config` checks a configuration without starting anything.

## Core

### `RUCHE_ENV_FILE`

Optional: env file read at start and on reload (dotenv syntax).

### `RUCHE_DATA_DIR`

Required: state and slot directory.

Example:

```sh
RUCHE_DATA_DIR=/path/to/ruche-data
```

### `RUCHE_MODE`

Required: persistent | jit

Example:

```sh
RUCHE_MODE=persistent
```

### `RUCHE_LOG_LEVEL`

Required: error | warn | info | debug

Example:

```sh
RUCHE_LOG_LEVEL=info
```

### `RUCHE_LOG_FILE`

Optional: log file. Unset means stderr.

### `RUCHE_SHUTDOWN_GRACE_SECS`

Required: seconds given to the runner to exit on SIGTERM before SIGKILL.

Example:

```sh
RUCHE_SHUTDOWN_GRACE_SECS=30
```

### `RUCHE_RESTART_BACKOFF_MIN_SECS`, `RUCHE_RESTART_BACKOFF_MAX_SECS`

Required: restart delays in seconds (exponential between min and max).

Example:

```sh
RUCHE_RESTART_BACKOFF_MIN_SECS=2
RUCHE_RESTART_BACKOFF_MAX_SECS=300
```

## Runner

### `RUCHE_RUNNER_DIR`

Required: official runner distribution directory.

Example:

```sh
RUCHE_RUNNER_DIR=/path/to/actions-runner
```

### `RUCHE_RUNNER_ENTRYPOINT`

Required: start script, relative to the runner directory.

Example:

```sh
RUCHE_RUNNER_ENTRYPOINT=bin/Runner.Listener
```

### `RUCHE_RUNNER_ARGS`

Optional: comma-separated arguments given to the entry point (the official listener needs: run).

Example:

```sh
RUCHE_RUNNER_ARGS=run
```

### `RUCHE_RUNNER_CHECK_ARGS`

Required when the sandbox is bwrap: arguments that make the runner start, print something and exit with 0 (the official listener: --version). Ruche runs it in the sandbox at start and refuses to start if it fails.

Example:

```sh
RUCHE_RUNNER_CHECK_ARGS=--version
```

### `RUCHE_RUNNER_NAME_PREFIX`

Required in jit mode and for token registration: prefix of runner names, unique per instance.

### `RUCHE_RUNNER_LABELS`

Required in jit mode: comma-separated labels (include the default ones you want).

### `RUCHE_RUNNER_WORKER_NAME`

Required when the watchdog is on: exact process name of the job process (15 characters max).

Example:

```sh
RUCHE_RUNNER_WORKER_NAME=Runner.Worker
```

### `RUCHE_RUNNER_AUTO_UPDATE`

Optional: true enables the runner updater. Unset means off.

### `RUCHE_RUNNER_RELEASES_API_URL`

Required when auto update is on: address of the latest official runner release. https only (http for a loopback address): the program to run and its hash come from there.

### `RUCHE_RUNNER_ASSET_PATTERN`

Required when auto update is on: release asset name with a {version} placeholder, for example actions-runner-linux-x64-{version}.tar.gz

### `RUCHE_RUNNER_UPDATE_INTERVAL_SECS`

Required when auto update is on: seconds between two looks for a newer runner.

### `RUCHE_RUNNER_UPDATE_MAX_DOWNLOAD_MB`, `RUCHE_RUNNER_UPDATE_MAX_UNPACKED_MB`

Required when auto update is on: largest archive to download, and largest size once unpacked (MB).

### `RUCHE_RUNNER_UPDATE_TIMEOUT_SECS`

Required when auto update is on: time allowed to each request and to the whole download (seconds).

## GitHub (required for jit mode and for the UI repository list)

### `RUCHE_GITHUB_AUTH`

How Ruche gets its GitHub credential. Required when GitHub is used.

- token: a token you give in `RUCHE_GITHUB_TOKEN` (or `_FILE`) below.
- app:   a GitHub App of your own, connected from the web UI (see docs/github-connection.md). Needs the UI, `RUCHE_PUBLIC_URL` and `RUCHE_GITHUB_WEB_URL`; no token variable is set.

### `RUCHE_PUBLIC_URL`

Address at which YOUR BROWSER reaches this Ruche, for example `https://ruche.example.org` or, on the same machine, `http://127.0.0.1:8080` (no path). GitHub sends your browser back to it after the App is created and after you sign in. Required when `RUCHE_GITHUB_AUTH` is app.

### `RUCHE_GITHUB_WEB_URL`

Web address of GitHub (`https://github.com`, or your Enterprise host). Required when `RUCHE_GITHUB_AUTH` is app.

### `RUCHE_TOKEN_STORE_KEY_FILE`

Optional: file with the key of the encrypted store (64 hexadecimal digits, mode 0600; create one with `ruche generate-key`). Without it Ruche creates a key next to the data at the first start: that protects against a copy of the store file alone, not against someone who can read the data directory. Prefer a key kept elsewhere (a secret mount, another volume).

### `RUCHE_GITHUB_APP_CLIENT_ID`, `RUCHE_GITHUB_APP_SLUG`, `RUCHE_GITHUB_APP_CLIENT_SECRET`, `RUCHE_GITHUB_APP_CLIENT_SECRET_FILE`

Optional, only with `RUCHE_GITHUB_AUTH=app`: an App you created by hand. Give the three together (the client secret directly or by file). Leave them empty to create the App from the UI.

### `RUCHE_GITHUB_API_URL`

Required when GitHub is used: API base URL (change it for GitHub Enterprise).

### `RUCHE_GITHUB_API_VERSION`

Required when GitHub is used: value of the X-GitHub-Api-Version header.

### `RUCHE_GITHUB_TOKEN`, `RUCHE_GITHUB_TOKEN_FILE`

Only with `RUCHE_GITHUB_AUTH=token` (optional when the UI is on: it can be typed in the settings screen): fine-grained token with "Administration: read and write" and "Actions: read" on the managed repositories. Set exactly one of the two. The file must not be readable by group or others.

### `RUCHE_GITHUB_HTTP_TIMEOUT_SECS`

Required when GitHub is used: time allowed to each request to GitHub (seconds).

### `RUCHE_GITHUB_REPO_LIST_TTL_SECS`

Required when GitHub is used: seconds the repository list is kept in memory before GitHub is asked again (a refresh button forces it).

### `RUCHE_GITHUB_REPOS`

Optional: owner/name list seeded at start.

### `RUCHE_GITHUB_RUNNER_GROUP_ID`

Required in jit mode: id of the runner group (1 is the default group of a repository).

### `RUCHE_POLL_INTERVAL_SECS`

Required in jit mode: seconds between two looks at GitHub for the state of the runners.

### `RUCHE_IDLE_RUNNERS`

Required in jit mode: idle runners kept per repository (0 allowed; use at least 1 to see a runner online before any job). They only use slots that are free: a queued job of another repository takes the slot of one.

Example:

```sh
RUCHE_IDLE_RUNNERS=1
```

### `RUCHE_MAX_CONCURRENT_JOBS`

Required in jit mode: jobs running at the same time, all repositories together. A number of at least 1, or unlimited: no cap, every queued job gets a runner. With unlimited, set the memory guard (`RUCHE_RAM_LOW_MB`); jobs can still run the machine out of memory.

## Sandbox

### `RUCHE_SANDBOX`

Required: bwrap | none (none is for tests only).

Example:

```sh
RUCHE_SANDBOX=bwrap
```

### `RUCHE_BWRAP_PATH`

Required when `RUCHE_SANDBOX=bwrap`.

Example:

```sh
RUCHE_BWRAP_PATH=/path/to/bwrap
```

### `RUCHE_SANDBOX_NET`

Required when `RUCHE_SANDBOX=bwrap`: pasta (own loopback, Internet through NAT; checked at start, see docs/operations.md for the resolver on systemd-resolved hosts) or host (shared network, warning).

Example:

```sh
RUCHE_SANDBOX_NET=pasta
```

### `RUCHE_PASTA_PATH`

Required when `RUCHE_SANDBOX_NET=pasta`.

Example:

```sh
RUCHE_PASTA_PATH=/path/to/pasta
```

### `RUCHE_SANDBOX_DNS_FORWARD`

Optional, only with pasta: an address (for example 169.254.1.1, a link-local one nothing else uses) that pasta turns into the host's resolver. The job's resolver file then names it, so names resolve whatever the host's resolver is (a loopback stub: systemd-resolved, Docker's embedded resolver). Without it pasta copies the host's resolver list, which fails when that is a loopback address. No effect with `RUCHE_SANDBOX_NET=host`.

### `RUCHE_SANDBOX_RO_BINDS`

Required when `RUCHE_SANDBOX=bwrap`: host files or directories mounted read-only at the same path (system dirs, a minimal etc subset, toolchains).

### `RUCHE_SANDBOX_RO_MOUNTS`

Optional: host files shown read-only at ANOTHER path inside the sandbox, as /host/path:/path/inside. For example the real resolver list of a systemd-resolved host, shown as the resolver file (the local stub address is not reachable from a network namespace of its own).

### `RUCHE_SANDBOX_RW_BINDS`

Optional: host files or directories mounted read-write at the same path. check-config refuses any entry overlapping the runner dir, the data dir, the env file or a secret file.

### `RUCHE_SANDBOX_SYMLINKS`

Optional: link:target pairs created in the sandbox root.

### `RUCHE_SANDBOX_PATH`

Required when `RUCHE_SANDBOX=bwrap`: PATH inside the sandbox.

### `RUCHE_SANDBOX_LANG`

Optional: LANG given to jobs.

### `RUCHE_SANDBOX_PASS_ENV`

Optional: names (not values) of variables copied from Ruche's own environment to the runner, for example a proxy or a CA bundle. Names starting with RUCHE_ are refused.

### `RUCHE_SANDBOX_EXTRA_ENV`

Optional: KEY=VALUE list given to jobs. Never put secrets here.

## Resource limits

### `RUCHE_CPU_CORES`

Optional: cores allowed to the runner and its jobs, for example "2,3".

### `RUCHE_NICE`

Optional: niceness added to Ruche's own (like nice -n), inherited by the runner and its jobs.

### `RUCHE_IO_PRIORITY`

Optional: idle | best-effort:&lt;0-7&gt;

### `RUCHE_JOB_MAX_SECS`

Optional: kill a slot whose job runs longer than this.

### `RUCHE_RAM_LOW_MB`, `RUCHE_RAM_HIGH_MB`

Optional, set both or none: pause jobs when available RAM (MB) falls under LOW, resume above HIGH. While it is under LOW, no new runner starts either.

### `RUCHE_PROC_DIR`

Required when the watchdog is on: where the kernel shows processes and memory (the proc file system).

Example:

```sh
RUCHE_PROC_DIR=/path/to/proc
```

### `RUCHE_WATCHDOG_INTERVAL_SECS`

Required when the watchdog is on: seconds between two looks at the memory.

### `RUCHE_PAUSE_MAX_SECS`

Optional: resume anyway after this long paused.

## Web UI and API

### `RUCHE_BIND_ADDR`

Optional: host:port. Unset means no UI and no API.

### `RUCHE_UI_PASSWORD`, `RUCHE_UI_PASSWORD_FILE`

Optional: the administrator password. Set at most one of the two (the file must not be group or world readable). When neither is set, Ruche prints a one-time setup code on its console at start and the UI asks for it to set the password ("first setup"); the password is then kept only as a salted slow hash in the encrypted store, and can be changed in the settings screen. A password given here always wins and cannot be changed from the UI.

### `RUCHE_PASSWORD_HASH_ITERATIONS`

Required when the password is set in the UI (no `RUCHE_UI_PASSWORD`): iterations of the password hash (PBKDF2-HMAC-SHA256); higher is slower for an attacker and for you (about 0.3 s at 600000).

### `RUCHE_UI_PASSWORD_MIN_CHARS`

Optional: shortest password accepted when it is set in the UI.

### `RUCHE_UI_ALLOW_NON_LOOPBACK`

Optional: must be true to bind a non-loopback address (put a TLS reverse proxy in front).

### `RUCHE_UI_COOKIE_SECURE`

Optional: true adds the Secure flag to the session cookie.

### `RUCHE_UI_TRUSTED_PROXY`

Optional: comma-separated IP addresses of reverse proxies whose X-Forwarded-For header is believed. Set it when a proxy is in front, otherwise all clients share the proxy address in the login throttling.

### `RUCHE_UI_REFRESH_SECS`

Optional: seconds between automatic reloads of the dashboard (until live updates arrive).

### `RUCHE_UI_SESSION_TTL_SECS`, `RUCHE_UI_LOGIN_MAX_FAILURES`, `RUCHE_UI_LOGIN_LOCK_SECS`

Required when the UI is on.

### `RUCHE_UI_SSE_KEEPALIVE_SECS`

Required when the UI is on: heartbeat period of the live update stream.

### `RUCHE_UI_SSE_MAX_STREAMS`

Required when the UI is on: live update streams open at the same time (one per open dashboard); more get 503.

### `RUCHE_LOG_BUFFER_LINES`

Required when the UI is on: lines of runner output kept in memory.

### `RUCHE_UI_RECENT_JOBS`

Optional: finished jobs listed in the recent activity (repository, job name, result, duration, as the runner printed them). Kept in memory only: the list starts empty at each start. Unset: no list.

### `RUCHE_RELEASES_API_URL`

Optional: where to look for a newer release of Ruche, an address that answers like GitHub's "latest release" (`https://api.github.com/repos/<owner>/<repository>/releases/latest`). Unset or off: no check. Read only, no credential is sent, nothing is installed. Used with the web page only. https only (http for a loopback address).

### `RUCHE_UPDATE_CHECK_INTERVAL_SECS`

Required when the check is on: seconds between two looks (86400 is once a day).
