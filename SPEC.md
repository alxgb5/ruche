# Ruche specification

Status: M0 to M5 are implemented and merged. The first stable version is 0.1.0. What is and is not shown is in `docs/acceptance.md` and `docs/security-review.md`; the Docker deployment is little tested (`docs/docker.md`).

Ruche is one small Rust binary that supervises **self-hosted GitHub Actions runners**. It keeps the
official runner binary, registers runners through the GitHub API, runs each runner in a
`bubblewrap` sandbox, limits its resources, restarts it when it dies and offers a small web UI.

## 0. Goal and acceptance criteria

Goal: a web UI to drive your GitHub projects: list your repositories and connect self-hosted
runners to them, robust, fast and working out of the box.

Acceptance criteria (each one is checked by a test or a documented manual proof):

1. **New machine:** set the `RUCHE_*` variables, start the binary, log in to the UI with the
   password, see your repositories, click *Connect*; the runner is online in under one minute and a
   workflow runs on it.
2. **Survives a reboot** (no root, no systemd): see section 4.3.
3. **Disconnect** cleans GitHub (runner deleted) and the disk (slot directories wiped).
4. **Under 30 MB of RAM at idle** (resident set size, measured by a script with the UI and one idle
   runner supervised, output attached to the PR) and the first page served in under 1 s.
5. **Clean shutdown, state recovered at start, runners restarted automatically, authentication and
   CSRF protection, no secret in logs.**

## 1. Principles

1. **No hardcoded value.** No path, URL, name, port, limit or password in the source. Everything
   comes from `RUCHE_*` environment variables, documented in `.env.example`.
2. **No hidden default.** A variable is either *required* (Ruche refuses to start with a clear
   message naming it) or *optional* (when unset, the feature is off or the limit does not apply).
   Suggested values live only in `.env.example`, never in code.
3. **No secret in clear at rest.** Tokens and passwords are never committed, logged, written to disk
   in clear or put in error messages. They are held in memory in a `Secret` type that prints as
   `[redacted]`. The only secrets on disk are the ones of the GitHub connection made from the UI
   (section 4.5), in the encrypted store, and the key of that store (mode 0600).
4. **Official runner kept.** Ruche never reimplements the runner protocol. It starts and stops the
   official runner and gives it a registration.
5. **Only touch what Ruche started.** Ruche signals processes by PID or process group of its own
   children, never by name pattern. Several Ruche instances or foreign runners can share a host.
6. **No root, no daemon manager.** Runs as a normal user, in the foreground. A user cron line can
   start it safely (instance lock, section 2, and reboot survival, section 4.3).
7. **Never the whole test suite in a loop.** Run the tests of the module you changed; the full
   suite runs once before a PR (section 10).

Fixed internal names (file layout inside `RUCHE_DATA_DIR`, API routes) are part of this spec and
are not settings. Anything an operator would want to change is a variable.

## 2. Architecture

```mermaid
flowchart LR
  subgraph ruche[ruche binary]
    config --> supervisor
    config --> web
    pool --> supervisor
    supervisor --> sandbox
    supervisor --> limits
    watchdog --> supervisor
    runner_dist[runner dist + updater] --> supervisor
    pool --> github
    web --> github
    web --> supervisor
    web --> store
    pool --> store
  end
  sandbox -->|bwrap| listener[official runner + jobs]
  github -->|HTTPS| gh[(GitHub API)]
  listener -->|HTTPS| gh
```

| Module | Role |
|---|---|
| `config` | Reads and validates `RUCHE_*` (and an optional env file), redacts secrets, supports reload. |
| `secret` | `Secret` wrapper and log redaction. |
| `github` | API client: registration token, JIT config, list and delete runners, queued jobs, repositories. Handles rate limits and ETags. |
| `runner_dist` | Locates the runner distribution, reads its version, checks for releases, verifies SHA-256, installs a new version when idle. |
| `sandbox` | Pure function from config and slot to a `bwrap` argument list, plus a startup self-test. |
| `limits` | CPU affinity, niceness, IO priority, applied in the child before `exec`. |
| `supervisor` | One slot = one runner process. State machine, spawn, restart with backoff, graceful stop, job time limit. |
| `watchdog` | RAM guard: pauses (`SIGSTOP`) the job process tree under pressure, resumes it (`SIGCONT`) with hysteresis. |
| `procfs` | Readers for `/proc/meminfo` and the process tree of a given PID. |
| `pool` | Turns connected repositories into slots: creates JIT runners, cleans up, reconciles with GitHub. |
| `ci` | "Prepare CI": reads a workflow, says which jobs can move and rewrites their `runs-on` only, checked by parsing the result again. |
| `store` | `state.json`: connected repositories and slots (names, runner ids, never secrets). Atomic writes, mode `0600`. |
| `web` | HTTP server (axum): session auth, CSRF, server-rendered pages (maud) and fragments for htmx, SSE stream, embedded assets. |
| `main` | Subcommands: `run`, `check-config` (validates env, prints the redacted effective config), `update-runner`. |

Stack (final crate versions and features chosen in M1 with the size and RAM budget of section 0):
- `tokio` with a small runtime (current-thread for I/O, blocking work on a tiny pool), `axum`.
- `reqwest` with rustls and no default features, chosen in M1 by measurement (`docs/measurements.md`).
- `maud` for HTML templates (compile-time, no template files), `htmx` vendored into the binary
  (MIT, no CDN, no external request), SSE for live updates (slot states, logs, memory).
- `serde`/`serde_json`, `libc` or `nix` for signals and process groups.
- `saphyr-parser` (MIT or Apache-2.0, pure Rust): YAML events with their positions, so "Prepare CI"
  changes one value of a workflow and leaves every other byte.
- Criteria: MIT/Apache compatible, one static binary, no C build dependency, no `unsafe` outside a
  small wrapped signal module. Memory budget is measured by `scripts/check.sh` (acceptance 4); if a dependency
  breaks it, M1 changes the dependency, not the budget.

Data layout (all under `RUCHE_DATA_DIR`):

```
ruche.lock                 exclusive flock: a second instance exits at once
state.json                 connected repositories, slots (name, runner id, repository), pending
                           GitHub cleanups; never secrets, written atomically, mode 0600
runners/<version>/         runner distributions installed by the updater
slots/<slot-id>/{home,tmp,work,diag}   writable, recreated empty for each JIT runner
```

## 3. What is ported from the shell prototype

| Prototype piece | Logic kept | Change in Ruche |
|---|---|---|
| Sandbox launcher | Same mount model: system dirs read-only, minimal `/etc` subset, fresh `/proc`, `/dev`, tmpfs `/tmp`, runner dir read-only with a few writable sub-paths, cleared environment, new PID/IPC/UTS namespaces, `--die-with-parent`, `--new-session`. | Every path comes from config. Mounts are done at the same absolute path as on the host, so Ruche invents no path. |
| Keepalive (cron each minute, checks the process by name) | Relaunch the runner when it is gone, pinned to some cores, low priority. | Supervisor loop with exponential backoff, tracks its own child by PID. No cron needed for the runner. |
| RAM watchdog | Pause job processes below a low threshold, resume above a high one, or when no job is left. Dry-run and single-pass modes for tests. | Same hysteresis. Targets only descendants of the process Ruche started. Thresholds and interval are variables. |
| Manual runner update | Refuse when a job runs, read the latest release, check the archive SHA-256 against the release notes, stop the listener, extract, restart. | Automatic and opt-in. Stops only its own child. Extracts into a staging dir first. Fails closed on any checksum doubt. |
| Known limits (loopback reachable, credentials readable) | Documented honestly. | JIT mode removes the credential file. See section 5. |

## 4. Registration flows

Two modes, chosen by `RUCHE_MODE`.

### 4.1 `persistent` (existing runner, M4b)

An operator prepares a runner directory with the official `config.sh` (`RUCHE_RUNNER_DIR` must
contain its `.runner` file, or Ruche refuses to start). Ruche supervises that one runner:
sandbox, limits, memory guard, job time limit, restart with backoff (a runner that ran for at
least the maximum delay is restarted after the shortest one, a runner that keeps failing is
slowed down). Ruche never calls GitHub for it (no repository to connect, nothing to delete when
it stops: the registration is the operator's). Its working directory (`data/persistent`) is kept
between restarts, so caches survive. Credential files written by `config.sh` stay readable by the
sandboxed job (known limitation, see section 5).

The runner is replaced by the updater (section 4.4) when it is on; otherwise, when it asks for an
update (exit code 3 or 4) Ruche says so in the dashboard and the log, and the operator replaces
the runner directory. Registration with a token (`config.sh` driven by Ruche) is not planned: the
operator configures the runner by hand, or uses `jit` mode.

### 4.2 `jit` (preferred): one disposable runner per job

```mermaid
sequenceDiagram
  participant P as pool
  participant G as GitHub API
  participant S as supervisor
  participant R as runner in sandbox
  loop every RUCHE_POLL_INTERVAL_SECS, per enabled repo
    P->>G: GET queued workflow runs and their jobs (ETag, conditional)
    P->>P: demand = queued jobs matching our labels, minus idle slots
  end
  P->>G: POST /repos/{o}/{r}/actions/runners/generate-jitconfig {name, runner_group_id, labels}
  G-->>P: runner id + encoded_jit_config
  P->>S: create slot (fresh empty dirs) with the config in memory
  S->>R: start runner with the JIT config (child environment, never argv, never disk)
  R->>G: connects, takes one job, exits (JIT runners are always ephemeral)
  S->>P: slot ended
  P->>G: DELETE /repos/{o}/{r}/actions/runners/{id} (404 is fine)
  P->>S: wipe slot dirs
```

Rules:
- Number of slots is capped by `RUCHE_MAX_CONCURRENT_JOBS`, all repositories together, unless it is
  `unlimited`. `RUCHE_IDLE_RUNNERS` idle runners are kept per repository (0 means start only when a
  job is queued).
- Queued jobs come first: one runner per repository and per round, the repository with the fewest
  runners first; idle runners only take what is left. A queued job with no free slot takes the slot of
  a surplus idle runner of another repository, only after GitHub says that runner is not busy and has
  accepted its removal. A runner with a job is never stopped for another repository.
- While the memory guard has paused jobs, or the available memory is under `RUCHE_RAM_LOW_MB`, no
  runner is started.
- The queue is read from the `queued` runs, and, for a repository with no runner waiting, from the
  `in_progress` runs too (a job can wait inside a started run).
- Polling is the default (works behind NAT, no public endpoint). A `workflow_job` webhook can be
  added later as an optimisation, not needed for the first version.
- API calls use ETags and honour `Retry-After` and `X-RateLimit-*`. On errors Ruche backs off, it
  never loops hot.
- Startup reconciliation: list runners of each managed repository, delete the offline ones whose
  name starts with this instance prefix. The prefix must be unique per Ruche instance.
- Slot directories never survive a job: `home`, `tmp`, `work`, `diag` are removed and recreated.
- Token scope: fine-grained token with *Administration: read and write* on the managed
  repositories (and *Actions: read* to see queued jobs). This scope is wide (repository settings
  and access): it is needed by the runner API, so limit the token to the managed repositories only
  and prefer `RUCHE_GITHUB_TOKEN_FILE` in production. Organisation runners are out of scope.
- **What a job can read of the runner configuration (measured in M3, real run).** The official
  runner takes the JIT configuration from the variable `ACTIONS_RUNNER_INPUT_JITCONFIG`, then writes
  its registration to three files (`.runner`, `.credentials`, `.credentials_rsaparams`) in its root
  directory. A probe workflow run by a Ruche runner found that, without further isolation: the
  variable **is** readable in the environment of the listener process (`/proc/<pid>/environ`,
  same user, same PID namespace), and the three files **are** readable. Nothing of Ruche's own
  environment (`RUCHE_*`) is visible. So the configuration must be treated as readable by the job.
  Why this is acceptable: the runner is single use and ephemeral (the configuration sets
  `Ephemeral` and `DisableUpdate`), it already holds the job, and Ruche deletes it on GitHub as soon
  as it ends. Ruche reduces the exposure: the configuration never goes on a command line or to a
  file of Ruche's, and the runner's root directory is a memory file system that disappears with the
  job. The probe is `scripts/e2e-real-connect.sh` with the workflow described in `docs/measurements.md`.
- **Labels.** GitHub adds no default label to a just-in-time runner (measured): `RUCHE_RUNNER_LABELS`
  must list `self-hosted`, the operating system, the architecture and any custom label the workflows ask for.
- **Entry point.** Ruche starts the official listener directly (`bin/Runner.Listener run`), not the
  `run.sh` wrapper: the wrapper rewrites a helper script in the runner directory and restarts the
  listener in a loop, which a read-only runner directory and one-job runners do not need.

### 4.3 Connect, disconnect and reboot

**Connect** (UI button, `POST` route): the repository is added to `state.json` as *connected*;
`pool` immediately creates `RUCHE_IDLE_RUNNERS` JIT runners, and more as jobs queue up. Target:
online in under 60 s. Acceptance criterion 1 (runner *online* before any job is queued) holds only
with `RUCHE_IDLE_RUNNERS` of at least 1; the suggested value in `.env.example` is 1. With 0 (allowed,
saves resources) the repository shows as *connected, no idle runner* and a runner is created only
when a job is queued; the UI says so.

**Disconnect:** stop creating runners for the repository, stop its slots (graceful, then kill),
delete its runners on GitHub, wipe its slot directories, remove it from `state.json`. Each step is
retried and logged; a failed GitHub deletion is kept as a pending cleanup in `state.json` and
retried at the next start (no orphan, no silent loss).

**State recovery at start:** read `state.json`, take the instance lock, list runners on GitHub for
each connected repository, delete the stale ones carrying this instance prefix, wipe orphan slot
directories, then start the pool. Nothing depends on a previous process being alive.

**Reboot without root or systemd:** a user crontab with an `@reboot` line and a once-a-minute line
starts `ruche run`; the instance lock makes extra starts exit at once. Ruche documents the lines
but does not install them by itself. A session that is killed at logout is a host setting to check
(lingering is not available without root), see the open questions.

### 4.4 Runner updater (M5b, opt-in)

`RUCHE_RUNNER_AUTO_UPDATE=true` replaces the official runner by a newer official release. Only the
runner Ruche supervises is touched; any doubt fails closed (the old runner stays, the reason is in
the log and the dashboard, the next try comes at the next interval).

1. Every `RUCHE_RUNNER_UPDATE_INTERVAL_SECS` (and at start) Ruche reads `RUCHE_RUNNER_RELEASES_API_URL`
   (no credential is sent there) and the installed version (`RUCHE_RUNNER_CHECK_ARGS`, the version
   the program prints). Pre-releases and drafts are ignored; only a strictly newer version counts.
2. The archive named by `RUCHE_RUNNER_ASSET_PATTERN` is downloaded into `RUCHE_DATA_DIR/updates`
   (at most `RUCHE_RUNNER_UPDATE_MAX_DOWNLOAD_MB`, exactly the size announced, over the same
   protocol as the release, within `RUCHE_RUNNER_UPDATE_TIMEOUT_SECS`). Its SHA-256 must equal the
   one in the release notes on the line that names the archive (none, or two different ones: refused).
3. It is unpacked next to the runner directory (same file system), entry by entry: no absolute path,
   no `..`, no link leaving the directory, no hard link, device or fifo, at most
   `RUCHE_RUNNER_UPDATE_MAX_UNPACKED_MB`. Every link is then resolved for real and must end inside the
   new directory (chains of links that climb out are refused). The installed and the new program are
   asked for their version like a job is run (in the configured sandbox, cleared environment), never
   as Ruche itself; the new one must report the expected version. A release or download redirected
   to another protocol is refused, and the release answer is read only up to the download limit.
4. `persistent` mode: nothing is downloaded while a job runs; the runner must be idle, it is stopped,
   its registration files are copied into the new directory, the two directories are exchanged by two
   renames (the old one is put back if the second fails), the runner starts again; registration files
   are re-created exclusively without following links. `jit` mode: new runners wait for the exchange;
   running slots mount files of the old directory (`bwrap` binds them from the host), so **the old
   directory is kept until no slot started before the exchange is left**, then removed; idle ones are
   replaced so that they use the new program.
5. The parent of the runner directory must be writable (the new directory is a hidden sibling). If
   Ruche is killed between the two renames, the old directory is the hidden sibling named
   `.<name>.ruche-old-<pid>`: rename it back.

**The first runner.** In `jit` mode with `RUCHE_RUNNER_AUTO_UPDATE=true`, an **empty**
`RUCHE_RUNNER_DIR` is valid: a fresh container has no runner yet (the directory must exist, as for any
other runner directory). At start, before the sandbox
self-test (which runs the runner), Ruche installs the latest official release there with every check
above (hash from the release notes, safe unpacking, the program must run and report the version);
there is nothing to hold, retire or restart. If it fails (no route to GitHub, a release without a
hash, an archive that does not check out) nothing is installed and Ruche says why: it exits when
there is no web page, and keeps serving the page with the runners off when there is one (section 5). It never replaces anything: a runner directory that holds something but no runner program is
refused, and a runner that is already there is left to the periodic update. Without the updater, or
in `persistent` mode (a runner configured by hand), an empty directory is still a configuration
error. The directory must not be a mount point (it is removed and re-created by the exchange):
mount the volume on its parent. The hash comes from the notes of the same release over TLS; it
protects against a corrupted download, not against someone who controls the release.

**Release of Ruche itself.** With `RUCHE_RELEASES_API_URL` set, Ruche reads that address at start and
every `RUCHE_UPDATE_CHECK_INTERVAL_SECS`. A published release (not a draft or a pre-release) newer in
the order of Semantic Versioning is shown on the dashboard with a link to its notes (only a link of
the same protocol as the address), and in the status. "Not found" means no release yet. Nothing is
downloaded or installed; the Compose file turns the check on, `off` turns it off.

### 4.5 GitHub connection from the UI (M5e)

`RUCHE_GITHUB_AUTH` chooses how Ruche gets its GitHub credential: `token` (a fine-grained token in a
variable, as before) or `app` (a GitHub App of the operator's own, connected from the web UI). There
is no App of the project and no identifier of one anywhere: each instance creates its own, or is
given one by hand.

**Why a browser round trip works without an inbound port.** GitHub never connects to Ruche: it sends
the administrator's *browser* back to Ruche. `RUCHE_PUBLIC_URL` is the address that browser uses
(`https`, or `http` for a loopback IP address, no path). Behind a reverse proxy or in a container
it is the public address; on one machine it is `http://127.0.0.1:<port>`.

**Creating the App (manifest flow).** The *Create my GitHub App* form (name, optional organization)
posts a manifest from the administrator's browser to `{web}/settings/apps/new` (personal account) or
`{web}/organizations/{org}/settings/apps/new`. The manifest asks for the repository permissions
Metadata (read), Actions (read), Administration (read and write) and Contents (read), plus Contents,
Pull requests and Workflows (write) only when the form's optional box is checked, no webhook, no
event, a private App, and the two return addresses below. GitHub shows its own confirmation page; then it sends the
browser to `GET /github/app/callback?code&state`. Ruche exchanges the one-time code
(`POST {api}/app-manifests/{code}/conversions`, no credential) and keeps the App's client id, slug
and client secret in the encrypted store. **The private key and the webhook secret in the same answer
are never decoded, kept or logged.** An App made by hand is given by `RUCHE_GITHUB_APP_CLIENT_ID`,
`RUCHE_GITHUB_APP_SLUG` and `RUCHE_GITHUB_APP_CLIENT_SECRET(_FILE)` and must list
`{RUCHE_PUBLIC_URL}/github/callback` as its callback address.

**Connecting (web flow with `state` and PKCE).** *Connect GitHub* sends the browser to
`{web}/login/oauth/authorize` with a random `state` and an S256 code challenge; GitHub returns it to
`GET /github/callback?code&state`; Ruche exchanges the code (with the verifier and the client secret)
for a user access token and a refresh token. The token only reaches what both the user and the App
can reach: the repositories listed are those of the App's installations
(`GET /user/installations`, `GET /user/installations/{id}/repositories`), and the user chooses them
by installing the App on selected repositories.

**The callbacks need no session cookie.** The session cookie is `SameSite=Strict` and the return from
GitHub is a cross-site navigation, so the cookie is not sent. A callback is trusted only through its
`state`: random (256 bits), created by the signed-in administrator, single use, valid for
`RUCHE_UI_SESSION_TTL_SECS`; without a valid state nothing is asked of GitHub. The page that posts the
manifest and the dashboard are the only pages whose policy allows a form to GitHub's web address
(`form-action`): the first posts the manifest there, the second holds "Connect GitHub", whose answer
is a redirect to GitHub that browsers check against the policy of the page with the form. Every other
page keeps `form-action 'self'`.

**Tokens.** In memory as `Secret`, added to the redaction of every log line and error. User tokens
expire (8 hours by default) and come with a single-use refresh token: Ruche renews at half of the
life, writes the new pair to the store *before* using it, and retries a temporary failure; a refresh
token GitHub refuses ends the connection with a message asking to connect again (the App stays).
Every change of the store (a renewal, a sign-in, a disconnection, a forgotten App) is one step under
a single lock, and a renewal checks under that lock that its connection is still the current one: a
renewal that finishes after a disconnection or a new sign-in writes and uses nothing. *Disconnect* and
*Forget this App* also ask GitHub to revoke the access token (`DELETE {api}/applications/{client_id}/token`,
the App authenticating with its client secret), best effort.
After a restart the stored connection is used again without anyone present.

**The encrypted store** (`vault.bin` in the data directory): ChaCha20-Poly1305, a random nonce for
each write, the file name and format bound as associated data, mode 0600, written atomically and
flushed. The key is 32 random bytes as 64 hexadecimal digits in a mode-0600 file:
`RUCHE_TOKEN_STORE_KEY_FILE`, or, when unset, `vault.key` created next to the data at the first start
(Ruche says so in its log). A key next to the data protects against a copy or leak of the store file
alone, **not against someone who can read the data directory**; keep the key elsewhere in production.
A wrong key or a damaged file stops Ruche with a clear message and nothing is reset. `ruche
generate-key` prints a new key.

### 4.6 First setup and the settings screen (M5e2)

**Rule.** Ruche is configured with environment variables. Everything that decides what Ruche runs,
mounts or limits (paths, runner, sandbox, network, limits) comes from the environment only. Credentials
and identity (the UI password, the GitHub token, the GitHub App's id, slug and secret) can also be
entered in the web UI; Ruche writes them only to the encrypted store (section 4.5), never shows them
again, and an environment variable always takes priority and is shown as such. A web form that could
change what Ruche executes or mounts would turn a stolen UI session into code execution on the host:
that is why the list is closed.

**First setup.** With no password anywhere (`RUCHE_UI_PASSWORD` unset, nothing stored) Ruche prints
`FIRST SETUP ... <code>` on its console (standard error: never in the log file, never redacted away)
at each start. The code is random (8 characters, about 40 bits, no look-alikes), lives in memory
only and is single use. Until a password exists the only pages served are `GET /health`,
`/static/*` and `/setup`; every other request is redirected to `/setup`, which asks for the code and
the new password twice (and the minimum length if `RUCHE_UI_PASSWORD_MIN_CHARS` is set). A wrong code
counts against the same per-source throttle as logins. Success stores the password and signs the
administrator in. Honest limit: anyone who can read the console or the container log can finish the
setup first: on a shared host set the password by variable, or keep the UI on loopback.

**The password** is kept as a salted PBKDF2-HMAC-SHA256 hash (random 16-byte salt, cost
`RUCHE_PASSWORD_HASH_ITERATIONS` recorded with the hash) in the encrypted store. A login check runs on
a blocking thread and one check at a time, so the slow hash cannot be used to pile up work. Changing it
(settings screen) asks for the current one and ends every other session.

**The settings screen** (`GET /settings`; every change needs the session, the CSRF token and the
`Origin` check): the administrator password, the GitHub token (when `RUCHE_GITHUB_AUTH` is `token`
and the variable is unset), and the GitHub App identity typed by hand (when `app` and none is set).
Each shows "set by the environment (read only)", "set here" with replace/remove, or "not set". A
page reached over plain HTTP on a non-loopback address (no secure cookie) shows a warning: what is
typed there can be read on the way.

**The runner settings** (`POST /settings/runtime`, same checks) are the same screen's second part:
the settings that bound the load, the limits and the behaviour of Ruche, kept in `settings.json` (with a format number, `docs/state-formats.md`) in the
data directory (no secret in it, mode 600, written atomically, read at start and at every reload).
The list is **closed** (`prefs::FIELDS`, one test lists what must never be on it) and holds: the labels,
the idle runners, the jobs at the same time, the poll interval and the runner group; the job limit, the
CPU cores, niceness, disk priority, the two memory thresholds and the longest pause; the stop and
restart delays; the runner updater switch and its interval; the page refresh, the sign-in lifetime,
the repository list lifetime and the log level. What is **not** on it stays in the environment, on
purpose: whatever decides what Ruche runs, mounts or opens, or where a credential is sent (the mode,
the data and runner directories, the program and its arguments, every sandbox variable, the address
the page listens on and the proxies it trusts, the public address, the GitHub addresses and the
authentication mode, the key of the store, the updater's addresses and size limits, the password
hash cost, the login lockout, the log file). A stolen session can then change how much Ruche works, never
what it runs. Rules:
1. **The environment always wins.** A variable set by the process environment or by the env file is
   shown with its name as read only and refused if a forged post tries to change it; a saved value only
   fills in a variable that is unset there (`Loaded::from_settings` says which).
2. **Checked like the environment, before anything is written.** The whole configuration is built with
   the new values by the same code as at start (`Config::load_with_settings`); a refusal names the
   variable, never the value, and nothing is written. A name outside the list in the file, or in a
   post, is refused or not read at all.
3. **Applied by the reload.** After the write the configuration is read again: what the reload applies
   (the labels, the idle runners, the jobs at the same time, the poll interval, the runner group, the
   restart and stop delays, the job and memory limits, niceness, priorities and cores) reaches the
   runners started from then on, a running job is never interrupted; the others are saved, announced
   as "next start", and the page shows what is in force next to what is saved.
4. An empty field forgets the saved value (the variable is then unset, which Ruche refuses where it is
   required).

## 5. Sandbox model

Goal: a workflow job (possibly from an outside contributor) must not read or alter the host user's
files, Ruche's secrets, other slots or the runner binaries.
Non-goals: kernel exploits, filtering of the network traffic of jobs (jobs need the Internet; with
`pasta` only the host's loopback is cut off: the local network, other containers of the same Docker
network and the cloud metadata address stay reachable, see below), CPU/RAM abuse beyond the limits
below.

Always on (structural, not settings): `--unshare-pid --unshare-ipc --unshare-uts --die-with-parent
--new-session`, fresh `/proc` and `/dev`, tmpfs `/dev/shm` and `/tmp`, an empty environment.

Configurable (section 6): read-only binds (system dirs, a minimal `/etc` subset, toolchains such as
a Node install), extra read-write binds (browser cache, a helper script the entrypoint rewrites),
symlinks (`/bin` to `usr/bin` and so on), `PATH`, `LANG` and extra non-secret variables.

Rules:
- The runner directory is replaced by a memory file system (`--tmpfs`) that holds read-only views
  of the runner's own entries (every entry except hidden files and names starting with `_`), plus the
  slot's `work` and `diag` directories as `_work` and `_diag`. What the runner writes at start (its
  registration) lands in memory and disappears with the job; the shared runner directory is never
  written. Only the slot's `home`, `tmp`, `work`, `diag` and the configured extra paths are writable.
- A job holds no capability (`--cap-drop ALL`: `bwrap` started as user 0 would keep them all) and
  runs as the user Ruche runs as. Behind `pasta`, which starts `bwrap` as user 0 of its own user
  namespace, one more user namespace does that (`--unshare-user --uid <uid> --gid <gid>`).
- `RUCHE_DATA_DIR` is never mounted as a whole: a job cannot see other slots, `state.json` or the lock.
- The environment is built from scratch by Ruche (`env_clear` on the process it starts, not
  `--setenv` arguments, so that no value ever appears on a command line): `PATH`, `LANG`, `HOME` and
  `TMPDIR` (the slot's), the variables named in `RUCHE_SANDBOX_PASS_ENV` (copied from Ruche's own
  environment, for a proxy or a CA bundle), `RUCHE_SANDBOX_EXTRA_ENV`, and the JIT configuration.
  Ruche's own variables (token, UI password) never reach a job.
- With `RUCHE_SANDBOX=none` (tests only) the runner is not isolated: it runs from a copy of the
  runner directory made of hard links (one per slot), so the shared directory stays untouched.
- Start-up self-test (M4a): Ruche runs the runner's check command (`RUCHE_RUNNER_CHECK_ARGS`,
  `--version` for the official listener) in a throwaway slot, exactly like a real runner. If user
  namespaces, `bwrap` or `pasta` are unavailable, a mount does not exist or the runner cannot run
  in the sandbox, **no runner is started** and Ruche says why (`RUCHE_SANDBOX=none` exists for tests
  and logs a loud warning). Without a web page (`RUCHE_BIND_ADDR` unset) there is nobody to tell and
  Ruche exits with the reason. **With a web page it keeps running with the runners off**: the
  dashboard opens with a *Runners are off* box holding the reason, the first of the *Getting started*
  steps points at it, `/api/v1/status` carries it as `runtime_problem` (null otherwise) and the log
  has it, with a **note** when paths of the proc file system are mounted over the way a container
  runtime does it (`tmpfs`, `devtmpfs` or `proc` in `<RUCHE_PROC_DIR>/self/mountinfo`; an ordinary
  host's `binfmt_misc` is not counted), saying it **may** be the cause and how to lift it; the health
  check stays green because the page works; nothing runs jobs until the cause is
  fixed and Ruche restarted. The reason is why: a container that exits restarts in a loop and shows
  nobody anything. The same holds for the first install of the runner (section 4.4) and for the
  network check below. `ruche sandbox-exec <command>` runs any command in the configured sandbox,
  to check by hand what a job can and cannot do.
- Ruche never reaches inside the job's PID namespace; the watchdog works on host PIDs.

Network (`RUCHE_SANDBOX_NET`):
- `pasta`: the whole `bwrap` command runs inside a network namespace made by `pasta` (rootless,
  `RUCHE_PASTA_PATH`). The job gets Internet through a user-space gateway and a loopback of its own.
  Services listening on the host loopback, Ruche's UI port included, are not reachable. The command
  line is `pasta --quiet --config-net --no-map-gw -t none -u none -T none -U none -- bwrap ...`:
  `--config-net` gives the namespace its address and route (without it there is no network at all,
  found by the review of M4a on a real host), `--no-map-gw` removes the gateway as a way to the host,
  the four `none` forward no port in either direction. Checked by review on a host with `pasta`
  (passt 2026-01, Ubuntu 26.04, user namespaces allowed): loopback and public address of the host
  refused, Internet by address reachable. **To be preferred over `host` once the start-up network
  check passes on your host.**
- DNS: `pasta` copies the host's resolver list. On a host whose resolver is a loopback address
  (systemd-resolved's stub, Docker's embedded resolver: not reachable from a namespace of its own)
  no name resolves inside. **`RUCHE_SANDBOX_DNS_FORWARD=<address>` fixes that for every host**:
  `pasta` is given `--dns-forward <address>` (it answers there and asks the host's resolver, loopback
  or not), and Ruche writes, for each slot, a resolver file holding `nameserver <address>` and mounts
  it read-only over the job's resolver file (at the link's real path when the host's is a link that a
  read-only bind brings into the sandbox, as `bwrap` cannot mount over a link whose target the
  sandbox does not have; at its own path otherwise). Nothing else changes: the
  gateway is still not mapped to the host and no port is forwarded. Without the variable, show the
  real resolver list with `RUCHE_SANDBOX_RO_MOUNTS`, for example the file of the real upstream
  servers shown as the resolver file (see `docs/operations.md`). No effect with `host`.
- `pasta` starts the program in a new PID namespace. When Ruche itself runs inside a PID namespace
  (a container), **`pasta` must be a 2025 release or newer**: from the source, the 2023 release (Debian
  12) clones with a new PID namespace but no mount namespace and mounts no `/proc`, so `bwrap`, process
  1 there, does not find its own child (`open /proc/2/ns/ns failed`); the 2025 release adds the mount
  namespace and mounts `/proc`. The container image is Debian 13 for that reason. An optional build setting (`CI_TOOLS`, off by default) adds compilers and the system libraries of a headless Chromium, since a job has no root to install them. The self-test stops
  on it like on any sandbox that cannot start.
- Start-up network check with `pasta` (after the runner's check command): the Ruche program runs
  inside the sandbox (`ruche net-probe`) and must connect to the GitHub API host **by its name**
  (address, route and resolver work), and must NOT connect to a listener that the check itself
  opens on the host loopback (the isolation holds). If not, no runner is started and Ruche says which
  one failed (exit without a web page, runners off with one, as above). The host's public address is not probed.
  In `persistent` mode the host probed is the one of `gitHubUrl` in the runner's `.runner` file (there may
  be no web UI and so no API address); Ruche refuses to start when that file cannot be read.
- `host`: the network is shared. Every service listening on the host loopback is reachable from
  jobs, not only Ruche. Allowed, with a warning at start.
- Availability on a given host is not assumed: `pasta` is not installed on the development server,
  and installing it is outside Ruche's scope (needs the host owner's approval).

Known limitations (documented, as in the prototype):
- A job sees the **skeleton** of the parent directories of its own slot (empty directories named
  like the data directory, `slots` and the slot id, created as mount points for the slot's own
  paths). It sees names, no content: not the state file, not another slot, not a secret. Checked on a
  real `bwrap` 0.11.1 with a probing fake runner (review of M3).
- With `RUCHE_SANDBOX_NET=host`, loopback is reachable from jobs, **including the Ruche UI/API
  port and any other local service**. UI authentication and per-source failure counting are
  mandatory, and the UI should bind to loopback behind a reverse proxy.
- With `pasta`, only the loopback is cut off. A job reaches whatever else the host or the container
  reaches: other containers of the same Docker network, the local network, the cloud metadata
  address (169.254.169.254). Give Ruche a network with nothing else on it, and connect trusted
  repositories only.
- In `persistent` mode the runner credential files are readable by jobs. JIT mode avoids this
  file, but see the JIT config note in section 4.2.
- Same-UID processes outside the sandbox can read Ruche's environment. Prefer the `*_FILE`
  variants with a `0600` file; Ruche refuses a secret file readable by group or others.

## 6. Configuration: `RUCHE_*` variables

Booleans are `true` or `false`. Lists are comma-separated. Durations are in seconds.
"Required when" is the condition under which a missing value stops startup.
`ruche check-config` validates everything and prints the effective config with secrets redacted.

An optional `RUCHE_ENV_FILE` (dotenv syntax) is read at start and on reload. Variables set in the
real process environment win and cannot be reloaded; the others can be read again. On reload, the
whole config is re-validated; if invalid, the running one stays and the problems are shown.
**A reload applies only what can change while Ruche runs, from the next runner start, never
interrupting a job:** `RUCHE_RUNNER_LABELS`, `RUCHE_GITHUB_RUNNER_GROUP_ID`, `RUCHE_POLL_INTERVAL_SECS`,
`RUCHE_IDLE_RUNNERS`, `RUCHE_MAX_CONCURRENT_JOBS`, `RUCHE_SHUTDOWN_GRACE_SECS`,
`RUCHE_RESTART_BACKOFF_MIN_SECS`/`_MAX_SECS`, `RUCHE_JOB_MAX_SECS`, `RUCHE_NICE`, `RUCHE_IO_PRIORITY`,
`RUCHE_CPU_CORES`, `RUCHE_RAM_LOW_MB`/`_HIGH_MB` (not switching the guard on or off) and
`RUCHE_PAUSE_MAX_SECS`. **Every other change** (the GitHub address, token, version or timeout, the
interface and its password, the log, the mode, the runner program and its arguments, the data
directory, the runner name prefix, the whole sandbox) **is not applied**: the reload lists it as
needing a restart, and the configuration page keeps showing the value in force. A sandbox change
needs a restart on purpose: the start-up self-test and its warnings run again.

### Core

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_ENV_FILE` | optional | Env file read at start and on reload. |
| `RUCHE_DATA_DIR` | always | State and slot directory (section 2). |
| `RUCHE_MODE` | always | `persistent` or `jit`. |
| `RUCHE_LOG_LEVEL` | always | `error`, `warn`, `info`, `debug`. |
| `RUCHE_LOG_FILE` | optional | Log file. Unset means stderr. |
| `RUCHE_SHUTDOWN_GRACE_SECS` | always | Time given to the runner to exit on `SIGTERM` before `SIGKILL`. |
| `RUCHE_RESTART_BACKOFF_MIN_SECS` | always | First delay before restarting a dead runner. |
| `RUCHE_RESTART_BACKOFF_MAX_SECS` | always | Maximum delay. Backoff resets after a run longer than this. |

### Runner

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_RUNNER_DIR` | always | Official runner distribution (configured runner in `persistent` mode, read-only template in `jit` mode). May be empty in `jit` mode with the updater on: Ruche installs the first runner there (section 4.4). |
| `RUCHE_RUNNER_ENTRYPOINT` | always | Program to start, relative to the runner dir: `bin/Runner.Listener` for the official runner. |
| `RUCHE_RUNNER_ARGS` | optional | Arguments given to the entry point, for example `run` for the official listener (`bin/Runner.Listener`). Never put secrets here. |
| `RUCHE_RUNNER_CHECK_ARGS` | `bwrap` sandbox, auto update | Arguments that make the runner start, print and exit with 0 (`--version` for the official listener). Run in the sandbox at start: Ruche refuses to start if it fails. |
| `RUCHE_RUNNER_NAME_PREFIX` | `jit` | Prefix of runner names. Unique per instance. |
| `RUCHE_RUNNER_LABELS` | `jit` | Labels sent to GitHub, including the default ones you want (to verify, see section 12). Optional otherwise. |
| `RUCHE_RUNNER_WORKER_NAME` | watchdog on | Exact process name (`comm`, at most 15 characters) of the job process. Matched only among descendants of the supervised process. |
| `RUCHE_RUNNER_AUTO_UPDATE` | optional | `true` enables the updater. Unset means off. |
| `RUCHE_RUNNER_RELEASES_API_URL` | auto update | API URL of the latest runner release. Must be `https`; `http` is only accepted for a loopback address. |
| `RUCHE_RUNNER_ASSET_PATTERN` | auto update | Release asset name with a `{version}` placeholder, for the host architecture. |
| `RUCHE_RUNNER_UPDATE_INTERVAL_SECS` | auto update | Delay between release checks. |
| `RUCHE_RUNNER_UPDATE_MAX_DOWNLOAD_MB` | auto update | Largest archive accepted (also bounds the release answer). |
| `RUCHE_RUNNER_UPDATE_MAX_UNPACKED_MB` | auto update | Largest size once unpacked. |
| `RUCHE_RUNNER_UPDATE_TIMEOUT_SECS` | auto update | Time allowed to each request, to the whole download, and to the new program's version check. |

### GitHub

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_GITHUB_API_URL` | `jit`, UI repo list | API base URL (change for GitHub Enterprise). Must be `https`; `http` is only accepted for a loopback address (the token is sent there). |
| `RUCHE_GITHUB_AUTH` | any GitHub use | `token` or `app` (section 4.5). |
| `RUCHE_GITHUB_WEB_URL` | `app` | Web base URL of GitHub (`https`, or `http` for a loopback IP address). |
| `RUCHE_PUBLIC_URL` | `app` | Address at which the administrator's browser reaches Ruche (`https`, or `http` for a loopback IP address; no path). |
| `RUCHE_TOKEN_STORE_KEY_FILE` | optional | Key of the encrypted store (64 hexadecimal digits, mode 0600). Unset: created next to the data at the first start. Refused as a sandbox bind like the other secret files. |
| `RUCHE_GITHUB_APP_CLIENT_ID`, `RUCHE_GITHUB_APP_SLUG`, `RUCHE_GITHUB_APP_CLIENT_SECRET` or `RUCHE_GITHUB_APP_CLIENT_SECRET_FILE` | optional, `app` | An App made by hand, all three together. Unset: the App is created from the UI. |
| `RUCHE_GITHUB_API_VERSION` | any API use | Value of the `X-GitHub-Api-Version` header. |
| `RUCHE_GITHUB_TOKEN` or `RUCHE_GITHUB_TOKEN_FILE` | `token` | Fine-grained token (one of the two, secret). Refused when `RUCHE_GITHUB_AUTH` is `app`. |
| `RUCHE_GITHUB_HTTP_TIMEOUT_SECS` | any API use | Per-request timeout. |
| `RUCHE_GITHUB_REPO_LIST_TTL_SECS` | any API use | How long the repository list is served from memory before GitHub is asked again. |
| `RUCHE_GITHUB_REPOS` | optional | `owner/name` list seeded into `state.json` at start. |
| `RUCHE_GITHUB_RUNNER_GROUP_ID` | `jit` | Runner group id required by the JIT endpoint. |
| `RUCHE_POLL_INTERVAL_SECS` | `jit` | Queued-jobs polling period. |
| `RUCHE_IDLE_RUNNERS` | `jit` | Idle runners kept per repository (0 allowed). |
| `RUCHE_MAX_CONCURRENT_JOBS` | `jit` | Slot cap: a number of at least 1, or `unlimited`. `persistent` mode supervises exactly one runner. |

### Sandbox

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_SANDBOX` | always | `bwrap` or `none` (tests only). |
| `RUCHE_BWRAP_PATH` | `bwrap` | Path of the `bwrap` executable. |
| `RUCHE_SANDBOX_NET` | `bwrap` | `pasta` (own loopback, Internet through NAT) or `host` (shared network, warning). |
| `RUCHE_PASTA_PATH` | `pasta` | Path of the `pasta` executable. |
| `RUCHE_SANDBOX_DNS_FORWARD` | optional | With `pasta`: an address that `pasta` forwards to the host's resolver; the job's resolver file names it. Makes names resolve whatever the host's resolver is. No effect with `host`. |
| `RUCHE_SANDBOX_RO_BINDS` | `bwrap` | Host files or dirs mounted read-only at the same path. `check-config` refuses any entry that overlaps `RUCHE_DATA_DIR`, the env file, the log file (`RUCHE_LOG_FILE`, it holds the output of every slot) or a secret file (`*_FILE`), in either direction (a parent folder such as a home directory would let every job read the token), with the same canonicalisation as for writable binds. The runner directory itself may be bound read-only. |
| `RUCHE_SANDBOX_RO_MOUNTS` | optional | `/host/path:/path/inside` pairs: a host file shown read-only at another path (the real resolver list on a systemd-resolved host). Mounted after the plain read-only binds, so it wins over them. The host side gets the same overlap refusal as `RUCHE_SANDBOX_RO_BINDS`. |
| `RUCHE_SANDBOX_RW_BINDS` | optional | Host files or dirs mounted read-write at the same path. `check-config` refuses any entry that overlaps `RUCHE_RUNNER_DIR`, `RUCHE_DATA_DIR`, the env file or a secret file (`*_FILE`), after path canonicalisation and symlink resolution, in either direction (parent or child). Any `..` component in a bind entry is refused, and a path that cannot be resolved counts as overlapping. |
| `RUCHE_SANDBOX_SYMLINKS` | optional | `link:target` pairs created in the sandbox root. |
| `RUCHE_SANDBOX_PATH` | `bwrap` | `PATH` inside the sandbox. |
| `RUCHE_SANDBOX_LANG` | optional | `LANG` inside the sandbox. |
| `RUCHE_SANDBOX_PASS_ENV` | optional | Names of variables copied from Ruche's own environment to the runner (proxy, CA bundle). Values are never read from the config text. Names starting with `RUCHE_` are refused. |
| `RUCHE_SANDBOX_EXTRA_ENV` | optional | `KEY=VALUE` list for the job. Not for secrets. |

### Limits and watchdog

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_CPU_CORES` | optional | Cores allowed to the runner and its jobs, for example `2,3`. Unset means no pinning. |
| `RUCHE_NICE` | optional | Niceness added to Ruche's own, like `nice -n` (19 at most; a negative value needs privileges). Inherited by the runner and its jobs. |
| `RUCHE_IO_PRIORITY` | optional | `idle` or `best-effort:<0-7>`. |
| `RUCHE_JOB_MAX_SECS` | optional | Kill the slot when a job runs longer. |
| `RUCHE_RAM_LOW_MB` | optional, with the next | Pause jobs, and start no runner, when available RAM falls under it. |
| `RUCHE_RAM_HIGH_MB` | optional, with the previous | Resume above it. Must be greater than low. Setting only one is an error. |
| `RUCHE_PROC_DIR` | watchdog on | Where the kernel shows processes and memory (the `proc` file system). A setting, not a constant, so that the watchdog is tested on a fake tree and works on hosts that mount it elsewhere. |
| `RUCHE_WATCHDOG_INTERVAL_SECS` | watchdog on | Sampling period. |
| `RUCHE_PAUSE_MAX_SECS` | optional | Resume anyway after this long, with a warning. |

### Web UI and API

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_BIND_ADDR` | optional | `host:port`. Unset means no UI and no API. |
| `RUCHE_UI_PASSWORD` or `RUCHE_UI_PASSWORD_FILE` | optional | Single shared password (secret). Unset: it is set in the UI at the first start (section 4.6). Wins over a stored one and cannot be changed from the UI. |
| `RUCHE_PASSWORD_HASH_ITERATIONS` | UI on, no password variable | Iterations of the PBKDF2-HMAC-SHA256 hash of a password set in the UI. |
| `RUCHE_UI_PASSWORD_MIN_CHARS` | optional | Shortest password accepted when it is set in the UI. |
| `RUCHE_UI_ALLOW_NON_LOOPBACK` | optional | Must be `true` to bind a non-loopback address. TLS is expected from a reverse proxy. |
| `RUCHE_UI_COOKIE_SECURE` | optional | `true` adds the `Secure` flag to the session cookie. |
| `RUCHE_UI_TRUSTED_PROXY` | optional | IP addresses of reverse proxies whose `X-Forwarded-For` is believed (the last address, appended by the proxy). Unset: the peer address is used. Ruche warns at start when it is empty while the page listens on a non-loopback address (behind a proxy every visitor then shares one login lockout). |
| `RUCHE_UI_REFRESH_SECS` | optional | Reload period of the whole dashboard page, for a browser without scripts. Leave it unset when live updates work. |
| `RUCHE_UI_SESSION_TTL_SECS` | UI on | Session lifetime. |
| `RUCHE_UI_LOGIN_MAX_FAILURES` | UI on | Failed logins before a lock. |
| `RUCHE_UI_LOGIN_LOCK_SECS` | UI on | Lock duration. |
| `RUCHE_UI_SSE_KEEPALIVE_SECS` | UI on | Heartbeat period of the live update stream. |
| `RUCHE_UI_SSE_MAX_STREAMS` | UI on | Live update streams open at the same time (one per open dashboard); more get 503. |
| `RUCHE_LOG_BUFFER_LINES` | UI on | Runner log lines kept in memory per slot for the UI. |
| `RUCHE_UI_RECENT_JOBS` | optional | Finished jobs kept in memory for the recent activity: repository, job name, the result word the runner printed, duration. Nothing is written to disk and no output is kept; empty at each start. Unset: none. |
| `RUCHE_RELEASES_API_URL` | optional | Address of the latest release of Ruche. Set (and not `off`): Ruche says on the dashboard and in the status when a newer one is published. Read only, no credential sent. Must be `https` (`http` for a loopback address only); a redirect to another protocol is refused. |
| `RUCHE_UPDATE_CHECK_INTERVAL_SECS` | release check on | Delay between two looks. |

### Test only (never read by the binary)

| Variable | Meaning |
|---|---|
| `RUCHE_TEST_GITHUB_API_URL`, `RUCHE_TEST_GITHUB_API_VERSION` | API address and version for the opt-in real-API tests. |
| `RUCHE_TEST_GITHUB_TOKEN_READ` | Read-only token for the opt-in real-API tests (M2), from the secret store, never committed. |
| `RUCHE_TEST_GITHUB_TOKEN_SANDBOX` | Token limited to the throwaway test repository (M3), same rules. |
| `RUCHE_TEST_GITHUB_REPO` | `owner/name` of a throwaway repository for those tests. |

## 7. Web UI and HTTP routes

Server-rendered HTML (maud), enhanced with the vendored htmx. No external script, font or CDN,
strict `Content-Security-Policy` (`default-src 'self'`, no inline script). One binary, no build
step for the front end. Live updates use Server-Sent Events.

**The first steps.** In just-in-time mode the dashboard starts with a *Getting started* list while a
new installation is not finished: set the password, the runner program in place, create the GitHub
App and sign in (with `RUCHE_GITHUB_AUTH=app`; with a token those two steps are not there), let Ruche
reach the repositories, connect a repository, a runner is online. Exactly one step is the next one,
with what to do; the earlier ones show what was found; the list disappears once a runner is online.
It only reads the state Ruche already has (`onboarding::steps`), holds no secret and changes nothing,
and is part of the live fragment, so it moves on by itself. Not shown in `persistent` mode.

Auth and CSRF:
- `POST /login` checks the password in constant time and sets a random session cookie (`HttpOnly`,
  `SameSite=Strict`, `Secure` when configured, in-memory session store, TTL from config).
- Failed logins are counted **per source address**. After each failure the source waits longer,
  up to `RUCHE_UI_LOGIN_LOCK_SECS` once it reached `RUCHE_UI_LOGIN_MAX_FAILURES` failures; the
  others are not affected, so one source cannot lock the admin out. A global lock (everybody gets
  429 for `RUCHE_UI_LOGIN_LOCK_SECS`) starts only when `RUCHE_UI_LOGIN_MAX_FAILURES` **distinct**
  sources failed within that time, which looks like a distributed guessing attempt.
- Every state-changing request needs the per-session CSRF token (header sent by htmx, or hidden
  form field) and a matching `Origin`; otherwise 403. `GET` never changes state.
- The `Origin` check compares with the `Host` header: behind a reverse proxy, forward `Host` unchanged.
- The referrer policy is `same-origin`: with `no-referrer` browsers send `Origin: null` with form posts and the check above would refuse every sign-in. A request with no usable `Origin` (absent or `null`) is accepted only when the browser says `Sec-Fetch-Site: same-origin` (a header scripts cannot set); an explicit foreign `Origin` is always refused.
- The "source" of a login attempt is the **client address**: the peer address, or, when the peer is listed in
  `RUCHE_UI_TRUSTED_PROXY`, the last address of `X-Forwarded-For` (the one the proxy appended; earlier
  entries are client input and ignored). Without `RUCHE_UI_TRUSTED_PROXY` behind a proxy, everybody
  shares the proxy's address and one client can slow the others down: set it.
  Limit: with `RUCHE_SANDBOX_NET=host` a job reaches the UI port from the host loopback, the same
  address as a local proxy, so it can forge `X-Forwarded-For` to dodge the per-source counter or to
  fake many sources and trigger the global lock. `RUCHE_SANDBOX_NET=pasta` removes that path (section 5).
- All routes except `GET /health` and the login page need a session.

| Method and path | Purpose |
|---|---|
| `GET /health` | Liveness, no detail: `ok`. |
| `GET /login`, `POST /login`, `POST /logout` | Login form, session start, session end. |
| `GET /` | Overview: notices, the first steps, the running jobs (repository, job name, time), one card per connected repository (state, last finished job, runners, error, actions; those with a job first), a summary of the runners, the recent jobs (`RUCHE_UI_RECENT_JOBS`) and the GitHub connection. A search by name of the connected repositories is added by the script. First paint without JS. Every signed-in page has a sidebar (a top bar on a small screen). |
| `GET /jobs` | Two panes: the runners (busy first) and the finished jobs on the left, with a search and a status filter; the output of the chosen runner on the right, with find, follow, wrap and full screen. `?runner={id}` chooses one (works without JS). On a small screen the output replaces the list. The output of an ended runner is not kept: the page script keeps what it already received. |
| `GET /repositories` | The repositories that are not connected, with the *Connect* buttons. The list scrolls in a box of its own; the script adds a search by name and a visibility filter, done in the browser and kept for the tab. |
| `POST /repos/{owner}/{name}/connect` | M3. Connects a repository (session, CSRF token, Origin; 404 unknown, 409 archived or not administrator). |
| `POST /repos/{owner}/{name}/disconnect` | M3. Stops its runners, deletes them on GitHub, wipes their directories, removes it from the state. |
| `POST /repos/refresh` | M2. Asks GitHub for the repository list again now (CSRF token needed), then redirects to `/repositories`. |
| `GET /live?view=overview\|jobs\|repositories` | M5a. Fragment: the part of that page that changes (`overview` when no view is given; 404 for another). The page asks for it again on each `changed` event. Without a session: 401 (never the login page). |
| `POST /slots/{id}/restart` | M5a. Restart a runner (form with the CSRF token; 404 unknown, 409 while a job runs unless `force` is sent, 409 already stopping). In `jit` mode the pool replaces it, in `persistent` mode it is started again at once, no penalty. Redirects to `/jobs` when the form says `back=jobs`, else to `/`. |
| `GET /slots/{id}/logs` | M5a. Last runner output lines as escaped text (untrusted data), a fragment for the page script, lines that report an error marked; without the script it redirects to `/jobs?runner={id}`. 404 unknown (a fragment instead says the runner has ended). |
| `GET /repos/{owner}/{name}/ci` | "Prepare CI", connected repositories only: reads the workflows of the default branch, shows per job what would change (`runs-on` only) or why it is left to the person, the new content of each file, and in `app` mode with the rights to write a form. Changes nothing. Warns on public repositories. |
| `POST /repos/{owner}/{name}/ci/pull-request` | Session, CSRF token, Origin. Reads everything again; 409 and no write when the rights are missing, a file or the labels changed since the page, a job cannot be changed, or a public repository is not confirmed. Then: new branch `ruche/prepare-ci-<random>`, one commit per file, draft pull request. Never the default branch, never a merge. A failure after the branch exists names it. |
| `GET /events` | M5a. SSE stream: `event: changed` when a runner, a phase, a job or a repository changed, `event: output` when a runner only printed, a comment as heartbeat every `RUCHE_UI_SSE_KEEPALIVE_SECS`. Limited to `RUCHE_UI_SSE_MAX_STREAMS` at once (503 beyond). Ends with the session and when Ruche stops. The page script (`/static/app.js`) turns `changed` into a request for `/live`, and both into a request for the output shown (at most twice a second for `output`). |
| `GET /api/v1/status` | M5a. Read-only JSON for monitoring: version, mode, counts of runners by phase, connected repositories, memory guard, a newer release of Ruche when the check found one (`newer_release`). Same session as the pages. |
| `GET /static/htmx.min.js`, `/static/app.js`, `/static/theme.js`, `/static/copy.js`, `/static/app.css` | Vendored htmx (see `assets/README.md`), a small script (live updates, search and filters, the output panel), the theme script, the copy script, the stylesheet. No external load, no session needed. Themes: Dark (default: black, thin lines), Classic, Modern, Mono, Violet; one stylesheet for the components, each theme only sets variables (system fonts, no brand logo or font); chosen in the sidebar, kept in the browser (`localStorage`); Classic, Modern and Mono follow the browser's light or dark, Dark and Violet are always dark; without scripts, Dark. A test checks the contrast of each. |
| `GET /config` | Effective config; secrets shown only as `set` or `unset`. |
| `POST /reload` | Same as `SIGHUP`. Invalid: 422 with every problem (variable names, never values), nothing changes. Valid: what can change live is applied, every other changed variable is listed as needing a restart (and is not applied). |
| `GET /config` | The configuration in force (not the file's), secrets shown as `set`/`unset`. |
| `GET /setup`, `POST /setup` | M5e2. First setup (section 4.6): the console code and the new password. Served only while no password exists, and then it is the only page. |
| `GET /settings`, `POST /settings/password`, `POST /settings/github-token`, `POST /settings/github-token/clear`, `POST /settings/app`, `POST /settings/runtime` | M5e2 and the runner settings. Credentials and identity, then the closed list of runner settings (section 4.6). Session, CSRF token and Origin needed. |

Errors are a plain page or fragment with the right status (400, 401, 403, 404, 409, 429, 503), never
a stack trace or a secret. A read-only JSON `GET /api/v1/status` may be added in M5 for monitoring.

## 8. Threat model and security checklist

Assets: the GitHub token, the UI password, the host user's files, other repositories' code and
secrets visible to jobs, the repository settings reachable through the token.

| Threat | Mitigation |
|---|---|
| Malicious workflow (outside contributor, compromised dependency) reads host files | `bwrap` with read-only system, cleared env, only slot dirs writable (section 5). |
| Job reads Ruche's secrets | Not in the job env; data dir not mounted; secrets only in Ruche's memory or `0600` files outside every mount; `check-config` refuses overlapping writable binds. |
| Job reaches the UI or other local services | `RUCHE_SANDBOX_NET=pasta` (own loopback). With `host`, auth and per-source throttling. |
| Job reaches other machines or containers | Not filtered, with `pasta` either (local network, Docker network, cloud metadata address): a network of its own for Ruche and trusted repositories only. |
| Job steals the JIT config | Assumed readable; single use, runner deleted after its job; tested. |
| Job tampers with the runner or next jobs | Runner dir read-only; slot dirs wiped after every JIT job. |
| Job exhausts RAM or CPU | Pinning, nice, RAM watchdog (pause), job time limit. |
| Attacker on the network guesses the UI password | Bind to loopback by default, `RUCHE_UI_ALLOW_NON_LOOPBACK` explicit, throttling, TLS expected from a reverse proxy, `Secure` cookie. |
| CSRF or clickjacking against the UI | Session token, `Origin` check, `SameSite=Strict`, CSP with `frame-ancestors 'none'`. |
| XSS through runner logs or repository names | maud escapes by default; logs shown as text; no inline script. |
| Secret leaks in logs, errors or git | `Secret` type, redaction, error scrubbing, local scan (section 10), no secret on disk. |
| Compromised runner release | The SHA-256 comes from the same source as the archive (release notes): it detects corruption, **not a compromised release**. Updates are opt-in and the limit is documented. |
| Over-wide token | Fine-grained token limited to managed repositories, `_FILE` in production, documented. With an App: three repository permissions only, the user picks the repositories at installation. |
| Forged or replayed return from GitHub (login CSRF) | `state` random, created by the signed-in administrator, single use, expires; PKCE; nothing is asked of GitHub without a valid state. |
| Stolen store file | ChaCha20-Poly1305 under a key kept in another file; with the generated key next to the data this covers a copy of the file only (stated in the log, the docs and here). |
| Lost refresh token (crash while renewing) | The new pair is written before it is used; a refusal from GitHub ends the connection with a message asking to connect again, never silently. |
| Private key or webhook secret of a created App | Never decoded, stored or logged: only the client id, slug and client secret are read from the answer. |
| Someone finishes the first setup before the owner | The setup code is printed on the console only; single use, memory only, throttled per source; documented limit for a shared host (set the password by variable). |
| Secret typed in a page read on the way | Warning when the UI is reached over plain HTTP on a non-loopback address; HTTPS through a proxy advised; fields never refilled, answers `no-store`. |
| Settings form turned into code execution | The list of editable settings is closed to credentials and identity; paths, sandbox, binds and limits are environment-only. |
| Orphan runners on GitHub after a crash | Pending-cleanup list in `state.json`, reconciliation at start. |
| "Prepare CI" changes more than asked, or opens a public repository to outside code | `runs-on` only, result parsed again, own branch, draft pull request, never a merge; public repositories need an explicit acceptance. |
| Misleading release notice | Off unless asked; read only, no credential, link of the same protocol, nothing installed. |
| Release built or replaced by someone else | Tag rule, one write job behind a reviewer, actions pinned by commit, provenance attestations, draft until published (`docs/releasing.md`). |

Out of scope: kernel or `bwrap` vulnerabilities, a hostile host owner, organisation-level runners.

Checklist:
- Secrets: `Secret` type, `_FILE` variants with permission check, redaction of known secret values
  in every log line and error; HTTP client errors scrubbed of the `Authorization` header.
- JIT config and registration token: memory and child environment only, never argv, never disk.
- Signals go only to PIDs Ruche spawned (and their descendants).
- Release archives: SHA-256 must appear in the release notes, otherwise abort and keep the old version.
- Ruche never prints the content of the env file; `check-config` prints names and redacted values.

## 9. GitHub API used

All calls carry `Authorization`, `Accept: application/vnd.github+json` and the
`X-GitHub-Api-Version` header from config, use ETags and honour rate-limit headers. Paths are
relative to `RUCHE_GITHUB_API_URL`.

| Purpose | Call | Permission (fine-grained token) |
|---|---|---|
| List repositories the token can see (M2) | `GET /user/repos` (paginated); in `app` mode `GET /user/installations` and `GET /user/installations/{id}/repositories` | Metadata: read |
| Create a JIT runner config (M3) | `POST /repos/{o}/{r}/actions/runners/generate-jitconfig` | Administration: write |
| List runners, find stale ones (M3) | `GET /repos/{o}/{r}/actions/runners` | Administration: read |
| Delete a runner (M3) | `DELETE /repos/{o}/{r}/actions/runners/{id}` | Administration: write |
| See queued jobs (M3) | `GET /repos/{o}/{r}/actions/runs?status=queued`, then `GET .../runs/{id}/jobs` | Actions: read |
| Read the workflows ("Prepare CI") | `GET /repos/{o}/{r}`, `GET .../contents/.github/workflows[/{file}]` | Metadata: read; Contents: read |
| Open a draft pull request (optional) | `GET .../git/ref/heads/{branch}`, `POST .../git/refs`, `PUT .../contents/{path}`, `POST .../pulls` | Contents, Workflows, Pull requests: write |
| Create the App (M5e, `app` mode) | `POST /app-manifests/{code}/conversions`, no credential | none |
| User access token (M5e, `app` mode) | `POST {web}/login/oauth/access_token` (code, then refresh), `GET /user` (account name) | the App's |
| Runner release, auto update only (M5b) | `GET RUCHE_RUNNER_RELEASES_API_URL`, then the archive address it names | none (no credential is sent) |
| Release of Ruche itself, only when asked | `GET RUCHE_RELEASES_API_URL` | none (no credential is sent) |

To verify with the real API: exact JIT body (`labels`, `runner_group_id`, `work_folder`), whether
default labels are added, and the behaviour of repositories that belong to an organisation.

## 10. Testing and checks

- Run the tests of the module you work on: `mkdir -p .tmp && TMPDIR="$PWD/.tmp" cargo test <module>`.
  **Never the whole suite in a loop**: the full suite runs once before a PR. Build with
  `-j 2`, at most 2 heavy jobs at once.
- All temp dirs come from one helper (`testutil::TempDir`) that deletes them on drop; `.tmp` is
  emptied at the end of a session.
- Process tests use a fake runner and fake worker: a throwaway script or binary with an exact,
  unique name, started by the test itself. Matching is by exact name among descendants of a PID the
  test spawned, never `-f`, never `pkill`. A test never signals a process it did not start.
- Pure logic is unit tested: config validation (including bind overlaps), `bwrap` argument builder
  (snapshot), watchdog state machine (fake meminfo values), backoff, checksum verification, CSRF
  and auth, route handlers.
- GitHub client tests run against a local mock server on an ephemeral port. Real-API tests are
  `#[ignore]`d, need `RUCHE_TEST_GITHUB_TOKEN_READ` (obtained through the secret store, never in a chat
  or a file) and the maintainer's approval before running against any repository.
- Supervision check (`scripts/check-supervision.sh`): on the release binary, one instance per data directory (a second start leaves quietly with code 0 and nothing on its error output), `SIGHUP` reload (a valid change is applied, an invalid one is refused and Ruche keeps serving), and the start-up self-test stopping Ruche with the reason when the sandbox program refuses to start.
- Memory budget test (`scripts/check-rss.sh`): start the release binary with the UI on, do a login,
  read `VmRSS`, fail above the budget of section 0. It also times the first page, stops the process
  it started with `SIGTERM` and checks the exit code and that no secret reached the logs. In M1 no
  runner is supervised yet; the figure is re-measured with one idle runner from M4.
- The gate is `scripts/check.sh`, run locally before each PR and by CI. It runs `cargo fmt --check`,
  `cargo clippy -- -D warnings`, `cargo test` (once, not in a loop), and three repository checks:
  1. **Hardcode check** over `src/`: absolute paths, URLs, IPv4, port numbers, token-like strings.
     One closed exception: in `src/sandbox.rs` and nowhere else, a line carrying
     `// hardcode-ok: <reason>` may hold the four literals `/proc`, `/dev`, `/dev/shm` and `/tmp`
     (structural mount points of the sandbox, part of its model). Those literals are removed from
     such a line before the scan; any other path, value or reason-less marker on it, and the marker
     in any other file, is refused. The self-test proves each of these refusals.
  2. **Env doc check**: the set of `RUCHE_*` names read by the source, the set in `.env.example` and the
     set described in this file are the same (`RUCHE_TEST_*` names are documented but not read).
  3. **Privacy check**: no e-mail address, home-directory path or agent/internal id pattern anywhere
     in tracked files. Secret-pattern scan on the diff.
- **CI** (maintainer decision, with the release process): `.github/workflows/ci.yml` runs the same
  script on every pull request and every push to `main`, on GitHub-hosted runners (the repository is
  public: a self-hosted runner would execute the code of anybody's pull request on its owner's
  machine). Read-only token, no secret, never `pull_request_target`, actions pinned by commit. A
  separate job runs `cargo audit` there and every week; it is not meant to be a required check.
  `rust-toolchain.toml` fixes the compiler used here and in CI; `rust-version` in `Cargo.toml` stays
  the oldest one that must work.
- **Public site**: `.github/workflows/site.yml` builds and checks it on pull requests and deploys
  nothing; `.github/workflows/pages.yml` publishes it with GitHub Pages on every push to `main`,
  after the maintainer has chosen the source "GitHub Actions" in the settings (`site/README.md`).
  The site is in English (root) and French (`fr/`). The French pages are checked against the English
  ones: a page translated by hand carries the hash of the English text it follows, and a changed
  English page fails the check until the French one is updated; a page not translated yet is a stub
  that links to the English one (`site/README.md`, *Translations*).
- **Releases** (`docs/releasing.md`): the maintainer alone puts a tag `vX.Y.Z`;
  `.github/workflows/release.yml` checks it, builds, and prepares a draft release; the maintainer
  publishes it.

## 11. Milestones

One milestone = one draft PR, then Ready for review, then review by the reviewer, then the
maintainer. No merge, release or publication without the maintainer's approval. Milestones follow
the maintainer's order (UI first); inside each one, steps are small commits.

| M | Content | Done when |
|---|---|---|
| M0 | This `SPEC.md` and `.env.example`. | Spec approved by the maintainer. **Stop here: no code before.** |
| M1 | Cargo skeleton, `config` + `secret` + `check-config` (required/optional, env file, `*_FILE`, redaction, bind-overlap refusal), `testutil::TempDir`, `scripts/check.sh` (local gate, no CI), minimal axum server with `/health`, `/login`, CSRF, CSP. Choice of HTTP client crate by measurement. | A missing required variable gives a clear error naming it; `scripts/check.sh` output in the PR (fmt, clippy, tests, three repository checks); RSS and binary size measured and recorded. |
| M2 | `github` client (auth, ETag, rate limits, error scrubbing) and the repository list page. | With a real read-only token (approved): your repositories appear on the first page in under 1 s from cache; mock-server tests. |
| M3 | Connect / disconnect: JIT config, `pool`, `store`, one runner per job, cleanup of GitHub and disk, pending-cleanup retry, sandbox argument builder (pure function), JIT config readability test (real run). `RUCHE_SANDBOX=none` is only for the tests of this milestone. | On a throwaway repository (approved): click *Connect*, runner online in under 1 min, a workflow runs, *Disconnect* leaves nothing on GitHub or disk. |
| M4a | Instance lock (one Ruche per data directory), `limits` (niceness, I/O priority, CPU cores, applied before the runner starts and inherited by its jobs), `watchdog` (pause and resume of the job processes with hysteresis, only below the slots Ruche started), job time limit, reload (`SIGHUP`, `POST /reload`, `/config`), start-up sandbox self-test, `ruche sandbox-exec`, `RUCHE_SANDBOX_NET=pasta` command line (unproven, see section 5), reboot lines documented (`docs/operations.md`). | Real run with the official runner: the runner and its job carry the configured limits; lock, reload and self-test checked on the release binary; the guard pauses only the job process below our slots (tests with a fake job process). |
| M4b | `persistent` mode: supervise a runner prepared by hand (restart with backoff, same sandbox and limits), replacing the shell prototype. | The prototype's runner can be moved under Ruche without changing its registration. |
| M5a | Live dashboard: vendored htmx, event stream (`GET /events`), `GET /live`, runner output, restart, `GET /api/v1/status`. | Reviewed in a real browser: a change appears without reload, no CSP violation. |
| M5b | Opt-in runner updater (section 4.4). | A real run against the real runner releases: an older runner is replaced by the latest, same registration, online again. |
| M5e | Connect GitHub from the UI (GitHub App, device flow, encrypted token store) instead of a token in a variable. | Real run with a test App; the connection survives a restart; no token in any log or page. |
| M5f | Redesign in the spirit of GitHub's interface (sober, repository list, badges, states; light and dark from the browser; mobile; no external resource, no GitHub asset). | Screenshots reviewed, size and memory checks unchanged, CSP unchanged. |
| M5d | Security review of section 8, Docker packaging (Dockerfile and compose, for example Coolify), README, acceptance recap. Release only with the maintainer's approval. | Checklist ticked, acceptance criteria of section 0 each proven. |

Note on order: M3 includes the sandbox argument builder (small) so that the first real end-to-end
run is already sandboxed; M4 adds the rest of the supervision.

## 12. Open questions and points to verify

Decisions by the maintainer (recorded as given):
- The five original questions: yes (no hidden defaults with values only in `.env.example`; reload =
  re-read config and apply at next runner start without ever interrupting a job; one shared UI
  password; repository-level runners only; dependencies).
- **Stack, explicit decision:** axum + tokio + htmx, with maud and SSE; the 30 MB memory budget is
  measured from M1. This replaces the first stack (threads, `ureq`, `tiny_http`).
- **Network isolation from the first phase:** `RUCHE_SANDBOX_NET=host|pasta` and `RUCHE_PASTA_PATH`.
- **`pasta`: yes, to be installed on the server before M4.** It needs administrator rights, so the
  maintainer runs it (Ruche's developer installs nothing). Source: the `passt` package of the
  distribution (`pasta` ships in it; check with `command -v pasta` and set `RUCHE_PASTA_PATH`).
  The exact command for the host is given to the maintainer when M4 starts.
- JIT config assumed readable by jobs until a test proves otherwise; refusal of overlapping writable
  binds; documented token scope and SHA-256 limit.
- **CI on GitHub-hosted runners** (replaces the earlier "no CI for now"): same gate,
  `scripts/check.sh`.

Still open, each before the milestone that needs it:
1. **Reboot survival (M4).** User crontab `@reboot` plus a once-a-minute line; does the host keep
   user processes alive after logout?
2. **Real tests (M2, M3).** Which throwaway repository and which token (requested through the secret
   store, never in a chat)?

Answered by measurement in M3 (real GitHub, official runner 2.338): GitHub adds no default label to a
just-in-time runner (list them); the runner reads its configuration from `ACTIONS_RUNNER_INPUT_JITCONFIG`
(no descriptor option exists), and a job can read it, see section 4.2; the JIT configuration disables the
runner's self-update; starting `bin/Runner.Listener run` directly works; the runner needs a writable root
for its registration files, hence the memory file system of section 5. Idle memory of the stack is
measured in `docs/measurements.md`.

Still to verify:
- **The real `bwrap` run.** The development environment forbids user namespaces inside its own
  sandbox (`bwrap` answers "No permissions to create a new namespace"), so the mount model of
  section 5 is covered by command-line snapshot tests and by a real run **without** sandbox, but not
  by a real run with `bwrap`. `scripts/e2e-real-connect.sh` runs the same scenario with
  `RUCHE_TEST_SANDBOX=bwrap` on a host that allows it: this must be done by someone with such a host
  before M3 is considered fully proven.
- Memory with one supervised runner in `bwrap` against the 30 MB budget (M4).
