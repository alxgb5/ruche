# Running Ruche

How to start Ruche, keep it running and look after it, on a machine where you have no root, no
systemd user session and no Docker. Paths below are placeholders.

## Start and stop

```
RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche check-config    # validates, prints (secrets hidden)
RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche run             # starts, stays in the foreground
```

`SIGTERM` or `SIGINT` stops Ruche cleanly: runners get `SIGTERM`, then `SIGKILL` after
`RUCHE_SHUTDOWN_GRACE_SECS`, their runners are deleted on GitHub and their directories wiped. The
connected repositories stay in the state file, so the next start serves them again.

## Surviving a reboot, or a crash (user crontab)

Ruche takes a lock on its data directory, so a second `ruche run` on the same directory leaves at
once with exit code 0 and prints nothing: it is safe to start it from cron every minute. Two lines
are enough (`crontab -e`):

```
@reboot     RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche run >> /path/to/ruche.out 2>&1
* * * * *   RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche run >> /path/to/ruche.out 2>&1
```

The first starts it after a reboot, the second restarts it within a minute if it ever stops (a crash,
a kill). The connected repositories come back by themselves: at start, Ruche deletes the runners and
slots left by the previous run and creates new ones. Whether a session-less user keeps its cron jobs
after logout depends on the host; test it once with a reboot.

Never start two Ruche with different data directories on the same runner names: `RUCHE_RUNNER_NAME_PREFIX`
must be unique per instance, because Ruche deletes the runners with its prefix that it does not know.

## Reload

`kill -HUP <pid>`, or the *Reload* button of the configuration page, reads the env file again
(variables of the process environment cannot change while it runs). An invalid change is refused:
the running configuration is kept and the problems are shown (variable names, never values).

A valid reload applies **only** what can change while Ruche runs, from the next runner start (a job
that runs is never interrupted): runner labels and group, polling period, idle runners, cap,
shutdown grace, restart backoff, job time limit, niceness, I/O priority, CPU cores, memory
thresholds and pause limit. **Everything else is not applied** and is listed as needing a restart:
the GitHub address and token (a token that is about to expire needs a restart after it is
changed), the interface and its password, the log, the mode, the runner program, the data directory,
the name prefix, the whole sandbox (it is checked again at start). The configuration page shows the
values in force, not the file's.

## Network with `pasta`

`RUCHE_SANDBOX_NET=pasta` gives each job a network of its own: Internet works, the host's loopback
(and so Ruche's own port and every service listening there) does not. **Only the loopback is cut
off**: a job still reaches whatever else the host or container reaches (the local network, other
containers of the same Docker network, the cloud metadata address 169.254.169.254). Give Ruche a
network with nothing else on it and connect repositories you trust. At start Ruche checks it from inside the
sandbox: the GitHub API host must be reachable by its name, a listener on the host loopback must not.

On a host whose resolver is a loopback address (systemd-resolved's stub, Docker's embedded
resolver), names do not resolve inside a namespace of its own. The simple fix, for every such host:

```
RUCHE_SANDBOX_DNS_FORWARD=169.254.1.1
```

`pasta` then answers at that address and asks the host's resolver (loopback or not), and each job's
resolver file names it (Ruche writes it per slot and mounts it over the job's resolver file; when the
host's resolver file is a link that a bind of `/etc` brings into the sandbox, over the link's target,
otherwise at its own path). Nothing else changes: the isolation from
the host's loopback is checked at start as before. Use an address nothing else uses (a link-local
one such as the example); it has no effect with `RUCHE_SANDBOX_NET=host`.

Without that variable, show the real resolver list instead:

```
RUCHE_SANDBOX_RO_MOUNTS=/run/systemd/resolve/resolv.conf:/etc/resolv.conf
```

(the first path is the file of real upstream servers on such hosts, the second the resolver file
inside the sandbox; do not list the second path in `RUCHE_SANDBOX_RO_BINDS` as well).

Ruche refuses to start when a read-only bind (or the host side of a read-only mount) is, contains or sits inside the data directory, the env file, the log file or a secret file: binding a whole home directory to give jobs a toolchain would also give them the token. Bind the toolchain folder only, or keep the secrets elsewhere.

If the whole `/etc` is in `RUCHE_SANDBOX_RO_BINDS`, the resolver file is a symbolic link there
(on Ubuntu, to the stub file under `/run/systemd/resolve`), and the link target does not exist in
the sandbox: `bwrap` answers "Can't create file at /etc/resolv.conf". Mount the real list on the
**target of the link** instead (tested on a real host):

```
RUCHE_SANDBOX_RO_MOUNTS=/run/systemd/resolve/resolv.conf:/run/systemd/resolve/stub-resolv.conf
```

Either way, if the check fails, no runner is started and Ruche says whether the network or the isolation failed (see "Checking the sandbox").

## Limits and memory guard

- `RUCHE_NICE` is added to Ruche's own niceness; `RUCHE_IO_PRIORITY` and `RUCHE_CPU_CORES` are set
  before the runner starts. Everything the runner starts, jobs included, inherits them.
- With `RUCHE_RAM_LOW_MB` / `RUCHE_RAM_HIGH_MB` the memory guard samples the available memory every
  `RUCHE_WATCHDOG_INTERVAL_SECS`. Under the low value it pauses the job process
  (`RUCHE_RUNNER_WORKER_NAME`) of the runners Ruche started, with everything it started, and resumes
  it at the high value. It never pauses a process that is not below a runner of this Ruche, and never
  the runner's own listener (it must keep its session). `RUCHE_PAUSE_MAX_SECS` ends a pause that lasts
  too long; the guard then stays quiet until the memory has recovered once.
  In `jit` mode no new runner starts while the memory is under the low value (or the jobs are paused).
- `RUCHE_MAX_CONCURRENT_JOBS` is shared by all the connected repositories. Queued jobs are served
  first; idle runners only use free slots, and a queued job takes the slot of an idle runner of
  another repository (a runner with a job is never stopped for that). With `unlimited` every queued
  job gets a runner: the memory guard is then the only protection, and it cannot rule out running out
  of memory (a paused job keeps what it holds, and a job takes its memory after its runner started).
- `RUCHE_JOB_MAX_SECS` stops a job that runs too long (checked every `RUCHE_POLL_INTERVAL_SECS`).

## Supervising a runner prepared by hand (`RUCHE_MODE=persistent`)

Use this to move an existing runner under Ruche without registering it again.

1. Take a runner directory configured with the official `config.sh` (it holds `.runner` and the
   credential files). Point `RUCHE_RUNNER_DIR` at it. Ruche refuses to start without `.runner`.
2. Stop whatever supervises it today (the old scripts, a cron line). Two supervisors on one runner
   would fight over its session.
3. Set the sandbox, limits and memory guard variables as in `jit` mode; the pool variables
   (`RUCHE_RUNNER_NAME_PREFIX`, `RUCHE_IDLE_RUNNERS`, ...) are not used, and without the web UI no
   GitHub token is needed. With the UI, the GitHub settings are still required (the repository list
   is shown, read only). The UI shows the runner state (starting, idle, busy) and its last error.
4. Ruche starts the runner in the sandbox and starts it again when it ends, waiting longer after
   each quick failure. Jobs work in `data/persistent/work`, kept between restarts; the `_work`
   directory inside the old runner directory is not used, so caches start empty.
   If the runner is killed hard (`SIGKILL`, a crash), GitHub keeps its old session for a while: the
   new process prints "A session for this runner already exists" and retries every 30 seconds until
   GitHub drops it (163 s in the real run). Nothing to do but wait.
   The registration files are read-only for the runner. When it exits with code 6 (it refreshed its
   configuration and cannot save it), Ruche says so; run the runner once by hand, outside Ruche, then
   start Ruche again.
5. The runner is never updated by Ruche. When it says it wants to update itself (exit code 3 or 4),
   Ruche reports it; stop Ruche, put a newer official runner in the directory (keeping `.runner`
   and the credential files), start Ruche again.

**Trust.** In this mode the files written by `config.sh` (`.runner`, `.credentials`,
`.credentials_rsaparams`) are in the runner directory seen by the job. A job can read them,
`.credentials_rsaparams` (the runner's private key) included, and could act as this runner. Use this
mode only for repositories whose workflows you trust. The `jit` mode has no such file.

## Keeping the runner up to date (`RUCHE_RUNNER_AUTO_UPDATE=true`)

Off by default. When on, Ruche looks at the latest official runner release every
`RUCHE_RUNNER_UPDATE_INTERVAL_SECS` and replaces the runner when a newer one exists (SPEC section 4.4
describes every check). What to know:

- Set `RUCHE_RUNNER_RELEASES_API_URL` (the "latest release" address of the runner repository),
  `RUCHE_RUNNER_ASSET_PATTERN` (the archive name with `{version}`, for your platform),
  `RUCHE_RUNNER_CHECK_ARGS` (the arguments that make the program print its version) and the three
  limits (download size, unpacked size, time). Nothing is sent to that address but a plain request.
- The archive is accepted only with the SHA-256 written in the release notes. A release without it
  is refused, and the dashboard and the log say why. Ruche keeps the old runner and tries again later.
- **First runner.** In `jit` mode with the updater on, `RUCHE_RUNNER_DIR` may be empty: at start Ruche
  installs the latest official runner there (same checks), before the sandbox self-test, and refuses
  to start with the reason if it cannot. A directory that holds something else is refused; a runner
  already there is left alone. Do not make the directory itself a mount point: mount the volume on
  its parent. This is what lets a container start without a runner in its image (`docs/docker.md`).
- The parent directory of `RUCHE_RUNNER_DIR` must be writable by Ruche: the new runner is unpacked
  next to it and the two directories are exchanged. If Ruche is killed exactly between the two
  renames, the old runner is the hidden directory `.<name>.ruche-old-<pid>` next to it: rename it back.
- `persistent` mode: waits while a job runs (the log says so), then stops the runner, keeps its
  registration files and starts it again. `jit` mode: running jobs are never interrupted.
- With the updater off, a runner that wants to update itself (exit code 3 or 4) is reported, and you
  replace the directory yourself.

## Hearing about a new release of Ruche

Off unless asked. Set both, then restart:

```sh
RUCHE_RELEASES_API_URL=https://api.github.com/repos/alxgb5/ruche/releases/latest
RUCHE_UPDATE_CHECK_INTERVAL_SECS=86400
```

The dashboard then shows a line with a link to the notes when a newer release is published, and
`/api/v1/status` carries it as `newer_release`. Nothing is downloaded or installed. The request holds
no credential; like any request, it tells the server your address and the version of Ruche. The
Compose file has it on: set `RUCHE_RELEASES_API_URL=off` to turn it off.

## Checking the sandbox

At start Ruche runs `RUCHE_RUNNER_CHECK_ARGS` in the sandbox. If that fails no runner is started and
Ruche says why: it exits with the reason when there is no web page, and **keeps serving the page with
the runners off** when there is one (a *Runners are off* box with the reason, the same reason in the
log and in `/api/v1/status`), so that nobody has to read a crash loop. Fix the cause and restart. To look by hand at what a job can see or reach:

This needs an installed runner (with an empty runner directory it only says so). Inside a container,
`pasta` must be a 2025 release or newer (`docs/docker.md`).

```
RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche sandbox-exec /usr/bin/id
RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche sandbox-exec /usr/bin/curl http://127.0.0.1:<port>
```

With `RUCHE_SANDBOX_NET=pasta` the second command must fail for a service listening on the host
loopback. With `host` it succeeds, which is why Ruche warns at start.
