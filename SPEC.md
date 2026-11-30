# Ruche specification

Status: draft for review. Nothing described here is implemented yet.

Ruche is one small Rust binary that supervises **self-hosted GitHub Actions runners**. It keeps the
official runner binary, registers runners through the GitHub API, runs each runner in a
`bubblewrap` sandbox, limits its resources, restarts it when it dies and offers a small web UI.

## 1. Principles

1. **No hardcoded value.** No path, URL, name, port, limit or password in the source. Everything
   comes from `RUCHE_*` environment variables, documented in `.env.example`.
2. **No hidden default.** A variable is either *required* (Ruche refuses to start with a clear
   message naming it) or *optional* (when unset, the feature is off or the limit does not apply).
   Suggested values live only in `.env.example`, never in code.
3. **No secret at rest.** Tokens and passwords are never committed, logged, written to disk or put
   in error messages. They are held in memory in a `Secret` type that prints as `[redacted]`.
4. **Official runner kept.** Ruche never reimplements the runner protocol. It starts and stops the
   official runner and gives it a registration.
5. **Only touch what Ruche started.** Ruche signals processes by PID or process group of its own
   children, never by name pattern. Several Ruche instances or foreign runners can share a host.
6. **No root, no daemon manager.** Runs as a normal user, in the foreground. A cron line can start
   it safely (see the instance lock below).

Fixed internal names (file layout inside `RUCHE_DATA_DIR`, API routes) are part of this spec and
are not settings. Anything an operator would want to change is a variable.

## 2. Architecture

```mermaid
flowchart LR
  subgraph ruche[ruche binary]
    config --> supervisor
    config --> api
    pool --> supervisor
    supervisor --> sandbox
    supervisor --> limits
    watchdog --> supervisor
    runner_dist[runner dist + updater] --> supervisor
    pool --> github
    api --> github
    api --> supervisor
    api --> store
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
| `pool` | (phase 2) Turns demand into slots: polls queued jobs, creates JIT runners, cleans up. |
| `store` | `state.json`: managed repositories and flags. Never secrets. Atomic writes, mode `0600`. |
| `api` | (phase 3) HTTP server, session auth, JSON routes, embedded static UI. |
| `main` | Subcommands: `run`, `check-config` (validates env, prints the redacted effective config), `update-runner`. |

Concurrency: plain threads and channels, no async runtime, to keep memory in the few-MB range.
Proposed crates (final choice in step 0, criteria: MIT-compatible, small, no C build dependency):
`serde`/`serde_json`, `ureq` with rustls, `tiny_http`, `libc`.

Data layout (all under `RUCHE_DATA_DIR`):

```
ruche.lock                 exclusive flock: a second instance exits at once
state.json                 managed repositories, enabled flags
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

### 4.1 `persistent` (MVP)

An operator prepares a runner directory with the official `config.sh` (or Ruche does it in step 9
with a registration token). Ruche supervises that one runner: sandbox, limits, watchdog, restart.
Credential files written by `config.sh` stay readable by the sandboxed job (known limitation).

Registration with a token (step 9):

1. `POST {api}/repos/{owner}/{repo}/actions/runners/registration-token` returns a token valid one hour.
2. Ruche runs the official `config.sh` unattended with the web URL of the repository, the token,
   the name (`RUCHE_RUNNER_NAME_PREFIX`) and the labels. The token is passed on stdin or in the
   child environment, never on a command line and never logged.
3. To remove a runner, the same flow with a `remove-token` (or `DELETE .../runners/{id}`).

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
- Number of slots is capped by `RUCHE_MAX_CONCURRENT_JOBS`. `RUCHE_IDLE_RUNNERS` idle runners are
  kept per repository (0 means start only when a job is queued).
- Polling is the default (works behind NAT, no public endpoint). A `workflow_job` webhook can be
  added later as an optimisation, not needed for the first version.
- API calls use ETags and honour `Retry-After` and `X-RateLimit-*`. On errors Ruche backs off, it
  never loops hot.
- Startup reconciliation: list runners of each managed repository, delete the offline ones whose
  name starts with this instance prefix. The prefix must be unique per Ruche instance.
- Slot directories never survive a job: `home`, `tmp`, `work`, `diag` are removed and recreated.
- Token scope: fine-grained token with *Administration: read and write* on the managed
  repositories (and *Actions: read* to see queued jobs). Organisation runners are out of scope.

## 5. Sandbox model

Goal: a workflow job (possibly from an outside contributor) must not read or alter the host user's
files, Ruche's secrets, other slots or the runner binaries.
Non-goals: kernel exploits, network isolation (jobs need the Internet), CPU/RAM abuse beyond the
limits below.

Always on (structural, not settings): `--unshare-pid --unshare-ipc --unshare-uts --die-with-parent
--new-session --clearenv`, fresh `/proc` and `/dev`, tmpfs `/dev/shm` and `/tmp`.

Configurable (section 6): read-only binds (system dirs, a minimal `/etc` subset, toolchains such as
a Node install), extra read-write binds (browser cache, a helper script the entrypoint rewrites),
symlinks (`/bin` to `usr/bin` and so on), `PATH`, `LANG` and extra non-secret variables.

Rules:
- The runner distribution is mounted read-only. Only the slot's `home`, `tmp`, `work`, `diag` are writable.
- `RUCHE_DATA_DIR` is never mounted as a whole: a job cannot see other slots, `state.json` or the lock.
- The environment is cleared. Ruche's own variables (token, UI password) never reach a job. In JIT
  mode the JIT config goes only to the runner process.
- Startup self-test: run a trivial command in the sandbox. If user namespaces or `bwrap` are
  unavailable, Ruche refuses to start (`RUCHE_SANDBOX=none` exists for tests and logs a loud warning).
- Ruche never reaches inside the job's PID namespace; the watchdog works on host PIDs.

Known limitations (documented, as in the prototype):
- Loopback is reachable from jobs, **including the Ruche UI/API port**. UI authentication and login
  throttling are therefore mandatory, and the UI should bind to loopback behind a reverse proxy.
  Network isolation with a filtering proxy is a possible later step.
- In `persistent` mode the runner credential files are readable by jobs. JIT mode avoids this.
- Same-UID processes outside the sandbox can read Ruche's environment. Prefer the `*_FILE`
  variants with a `0600` file; Ruche refuses a secret file readable by group or others.

## 6. Configuration: `RUCHE_*` variables

Booleans are `true` or `false`. Lists are comma-separated. Durations are in seconds.
"Required when" is the condition under which a missing value stops startup.
`ruche check-config` validates everything and prints the effective config with secrets redacted.

An optional `RUCHE_ENV_FILE` (dotenv syntax) is read at start and on reload. Variables set in the
real process environment win and cannot be reloaded; the others can. On reload, the whole config is
re-validated; if invalid, the old one stays and the error is logged. Sandbox changes apply to the
next runner start, a running job is never interrupted.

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
| `RUCHE_RUNNER_DIR` | always | Official runner distribution (configured runner in `persistent` mode, read-only template in `jit` mode). |
| `RUCHE_RUNNER_ENTRYPOINT` | always | Start script, relative to the runner dir. |
| `RUCHE_RUNNER_NAME_PREFIX` | `jit`, token registration | Prefix of runner names. Unique per instance. |
| `RUCHE_RUNNER_LABELS` | `jit` | Labels sent to GitHub, including the default ones you want (to verify, see section 10). Optional otherwise. |
| `RUCHE_RUNNER_WORKER_NAME` | watchdog on | Exact process name (`comm`, at most 15 characters) of the job process. Matched only among descendants of the supervised process. |
| `RUCHE_RUNNER_AUTO_UPDATE` | optional | `true` enables the updater. Unset means off. |
| `RUCHE_RUNNER_RELEASES_API_URL` | auto update | API URL of the latest runner release. |
| `RUCHE_RUNNER_ASSET_PATTERN` | auto update | Release asset name with a `{version}` placeholder, for the host architecture. |
| `RUCHE_RUNNER_UPDATE_INTERVAL_SECS` | auto update | Delay between release checks. |

### GitHub

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_GITHUB_API_URL` | `jit`, UI repo list, token registration | API base URL (change for GitHub Enterprise). |
| `RUCHE_GITHUB_WEB_URL` | token registration | Web base URL used for `config.sh --url`. |
| `RUCHE_GITHUB_API_VERSION` | any API use | Value of the `X-GitHub-Api-Version` header. |
| `RUCHE_GITHUB_TOKEN` or `RUCHE_GITHUB_TOKEN_FILE` | any API use | Fine-grained token (one of the two, secret). |
| `RUCHE_GITHUB_HTTP_TIMEOUT_SECS` | any API use | Per-request timeout. |
| `RUCHE_GITHUB_REPOS` | optional | `owner/name` list seeded into `state.json` at start. |
| `RUCHE_GITHUB_RUNNER_GROUP_ID` | `jit` | Runner group id required by the JIT endpoint. |
| `RUCHE_POLL_INTERVAL_SECS` | `jit` | Queued-jobs polling period. |
| `RUCHE_IDLE_RUNNERS` | `jit` | Idle runners kept per repository (0 allowed). |
| `RUCHE_MAX_CONCURRENT_JOBS` | `jit` | Slot cap. `persistent` mode supervises exactly one runner. |

### Sandbox

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_SANDBOX` | always | `bwrap` or `none` (tests only). |
| `RUCHE_BWRAP_PATH` | `bwrap` | Path of the `bwrap` executable. |
| `RUCHE_SANDBOX_RO_BINDS` | `bwrap` | Host files or dirs mounted read-only at the same path. |
| `RUCHE_SANDBOX_RW_BINDS` | optional | Host files or dirs mounted read-write at the same path. |
| `RUCHE_SANDBOX_SYMLINKS` | optional | `link:target` pairs created in the sandbox root. |
| `RUCHE_SANDBOX_PATH` | `bwrap` | `PATH` inside the sandbox. |
| `RUCHE_SANDBOX_LANG` | optional | `LANG` inside the sandbox. |
| `RUCHE_SANDBOX_EXTRA_ENV` | optional | `KEY=VALUE` list for the job. Not for secrets. |

### Limits and watchdog

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_CPU_CORES` | optional | Cores allowed to the runner and its jobs, for example `2,3`. Unset means no pinning. |
| `RUCHE_NICE` | optional | Niceness. |
| `RUCHE_IO_PRIORITY` | optional | `idle` or `best-effort:<0-7>`. |
| `RUCHE_JOB_MAX_SECS` | optional | Kill the slot when a job runs longer. |
| `RUCHE_RAM_LOW_MB` | optional, with the next | Pause jobs when available RAM falls under it. |
| `RUCHE_RAM_HIGH_MB` | optional, with the previous | Resume above it. Must be greater than low. Setting only one is an error. |
| `RUCHE_WATCHDOG_INTERVAL_SECS` | watchdog on | Sampling period. |
| `RUCHE_PAUSE_MAX_SECS` | optional | Resume anyway after this long, with a warning. |

### Web UI and API

| Variable | Required when | Meaning |
|---|---|---|
| `RUCHE_BIND_ADDR` | optional | `host:port`. Unset means no UI and no API. |
| `RUCHE_UI_PASSWORD` or `RUCHE_UI_PASSWORD_FILE` | UI on | Single shared password (secret). |
| `RUCHE_UI_ALLOW_NON_LOOPBACK` | optional | Must be `true` to bind a non-loopback address. TLS is expected from a reverse proxy. |
| `RUCHE_UI_COOKIE_SECURE` | optional | `true` adds the `Secure` flag to the session cookie. |
| `RUCHE_UI_SESSION_TTL_SECS` | UI on | Session lifetime. |
| `RUCHE_UI_LOGIN_MAX_FAILURES` | UI on | Failed logins before a lock. |
| `RUCHE_UI_LOGIN_LOCK_SECS` | UI on | Lock duration. |
| `RUCHE_LOG_BUFFER_LINES` | UI on | Runner log lines kept in memory per slot for the UI. |

### Test only (never read by the binary)

| Variable | Meaning |
|---|---|
| `RUCHE_TEST_GITHUB_TOKEN` | Token for the opt-in real-API tests, from the secret store, never committed. |
| `RUCHE_TEST_GITHUB_REPO` | `owner/name` of a throwaway repository for those tests. |

## 7. HTTP API

JSON under `/api/v1`, plus the embedded UI at `/` (one static page, no external script, font or
CDN, strict `Content-Security-Policy`). Errors use `{"error":{"code":"...","message":"..."}}` with
status 400, 401, 403, 404, 409, 429 or 503. Mutating requests are rejected when the `Origin`
header does not match the `Host`.

Auth: `POST /login` checks the password in constant time and sets a random session cookie
(`HttpOnly`, `SameSite=Strict`, in-memory session store, TTL from config). After
`RUCHE_UI_LOGIN_MAX_FAILURES` failures the endpoint answers 429 for `RUCHE_UI_LOGIN_LOCK_SECS`.
All routes except `/api/v1/health` and `/login` need a session.

| Method and path | Purpose |
|---|---|
| `GET /api/v1/health` | Liveness, no details: `{"status":"ok"}`. |
| `POST /api/v1/login` | Body `{"password":"..."}`. 204 plus cookie, 401, or 429. |
| `POST /api/v1/logout` | Ends the session. |
| `GET /api/v1/status` | Version, mode, uptime, runner version, `memory` (available MB, paused), jobs running and cap. |
| `GET /api/v1/slots` | Slots: id, repo, state (`starting`, `idle`, `busy`, `paused`, `stopping`, `failed`), start time, restart count, last exit code. |
| `GET /api/v1/slots/{id}/logs?tail=N` | Last lines of the runner output (`text/plain`), from the in-memory buffer. |
| `POST /api/v1/slots/{id}/restart` | Restart a slot (409 while a job runs unless `?force=true`). |
| `GET /api/v1/repos` | Managed repositories with their `enabled` flag. With `?available=true`, repositories the token can see. |
| `PUT /api/v1/repos/{owner}/{name}` | Body `{"enabled":true\|false}`. Adds or updates a managed repository. |
| `DELETE /api/v1/repos/{owner}/{name}` | Stops managing it and deletes its runners on GitHub. |
| `GET /api/v1/config` | Effective config; secret values shown only as `set` or `unset`. |
| `POST /api/v1/reload` | Same as `SIGHUP`. Returns validation errors if the new config is invalid. |

## 8. Security checklist

- Secrets: `Secret` type, `_FILE` variants, permission check, redaction of known secret values in
  every log line and error. HTTP client errors are scrubbed of the `Authorization` header.
- JIT config and registration token: memory and child environment only. Never argv, never disk.
- Runner output shown in the UI is data from jobs, treated as untrusted text (escaped, never HTML).
- Signals go only to PIDs Ruche spawned (and their descendants).
- Release archives: SHA-256 must appear in the release notes, otherwise abort and keep the old version.
- Ruche never prints the content of the env file; `check-config` prints names and redacted values.

## 9. Testing and CI

- Run: `mkdir -p .tmp && TMPDIR="$PWD/.tmp" cargo test`. All temp dirs come from one helper
  (`testutil::TempDir`) that deletes them on drop. Nothing large in the system temp dir.
- Process tests use a fake runner and fake worker: a throwaway script or binary with an exact,
  unique name, started by the test itself. Matching is by exact name among descendants of a PID the
  test spawned, never `-f`, never `pkill`. A test never signals a process it did not start.
- Pure logic is unit tested: config validation, `bwrap` argument builder (snapshot), watchdog state
  machine (feed fake meminfo values), backoff, checksum verification, API routing and auth.
- GitHub client tests run against a local mock server on an ephemeral port. Real-API tests are
  `#[ignore]`d and need `RUCHE_TEST_GITHUB_TOKEN`; they need the maintainer's approval before running
  against any repository.
- CI (GitHub Actions on the standard hosted runners, not on the self-hosted ones): `cargo fmt --check`,
  `cargo clippy -- -D warnings`, `cargo test`, plus three repository checks that fail the build:
  1. **Hardcode check** over `src/`: absolute paths, URLs, IPv4, port numbers, token-like strings.
  2. **Env doc check**: the set of `RUCHE_*` names in the source equals the set in `.env.example`.
  3. **Privacy check**: no e-mail address, home-directory path or agent/internal id pattern anywhere
     in tracked files. Secret-pattern scan on the diff.

## 10. Plan (small steps, one PR each)

**Phase 1, MVP: supervise one runner in `bwrap`, with watchdog and reload**

| # | Step | Done when |
|---|---|---|
| 0 | Cargo scaffold, CI (fmt, clippy, test), the three repo checks, `testutil::TempDir`. | CI green on an empty `main`. |
| 1 | `config` + `secret` + `check-config`. Required/optional logic, env file, `*_FILE`, redaction. | Missing required variable gives a clear error naming it. |
| 2 | `supervisor`: spawn the entrypoint in its own process group, restart with backoff, graceful stop, instance lock. | Tests with a fake runner: crash, restart, backoff, stop. |
| 3 | `sandbox`: argument builder, self-test, run the fake runner inside `bwrap`. | Snapshot tests, plus integration test where user namespaces exist. |
| 4 | `limits`: affinity, niceness, IO priority. | Verified on the child through `/proc`. |
| 5 | `watchdog`: meminfo parser, hysteresis, pause/resume of descendants. | Fake worker paused and resumed, nothing else touched. |
| 6 | Reload (`SIGHUP`, `RUCHE_ENV_FILE`) and clean shutdown. | Config change applied to the next start, invalid reload ignored. |
| 7 | `runner_dist`: version read and opt-in updater with checksum. | Update refused on a bad checksum or while a job runs. |

The prototype keeps serving its repository until the maintainer decides to switch; Ruche never touches it.

**Phase 2, GitHub API**

| # | Step | Done when |
|---|---|---|
| 8 | `github` client: auth, ETag, rate limits, error scrubbing. | Mock-server tests. |
| 9 | Token registration for `persistent` mode (`config.sh` unattended). | Opt-in real test on a throwaway repo (needs approval). |
| 10 | `pool` and `jit` mode: demand polling, slot lifecycle, cleanup, reconciliation. | One job runs on a disposable runner and the slot is wiped. |
| 11 | Real end-to-end run with a test token and a throwaway repository. | Documented result. |

**Phase 3, web UI**

| # | Step | Done when |
|---|---|---|
| 12 | HTTP server, session auth, throttling, `/health`, `/login`. | Auth tests, including the lock. |
| 13 | Read routes: `status`, `slots`, `logs`, `config`. | Route tests. |
| 14 | Repo routes and `reload`. | Enable/disable a repository from the API. |
| 15 | Embedded single-page UI. | Usable in a browser, CSP clean. |
| 16 | Security review and README/ops docs. | Checklist of section 8 ticked. |

Releases and publication are not part of the plan until the maintainer agrees.

## 11. Open questions and points to verify

For the maintainer:
1. **No hidden defaults** (principle 2) makes many variables required. OK, with recommended values only in `.env.example`?
2. **"Reload"** is read here as config reload on `SIGHUP` plus applying it to the next runner start. Is that the intent, or should it also include a hot restart of the runner?
3. **Dependencies**: threads, `ureq`, `tiny_http`, no async runtime. OK?
4. Repository-level runners only for now (no organisation runners). OK?
5. UI with one shared password and no user accounts. OK?

To verify during implementation (not assumed):
- Whether the JIT endpoint adds the default labels (`self-hosted`, OS, architecture) or needs them listed.
- That the runner accepts the JIT config through its environment and does not leave it visible to jobs.
- That a read-only runner directory works with writable bind mounts for `_work` and `_diag` (the prototype shows it does with existing directories), and whether to start `Runner.Listener` directly instead of the wrapper script.
- How the runner behaves when it wants to self-update inside the read-only sandbox.
