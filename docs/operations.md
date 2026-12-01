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
(variables of the process environment cannot change while it runs). A valid change applies from the
next runner start: a job that runs is never interrupted. An invalid change is refused, the running
configuration is kept, and the problems are logged and shown (variable names, never values).
Some settings need a restart (data directory, runner name prefix, `RUCHE_PROC_DIR`, the job process
name, the watchdog period, switching the memory guard on or off); Ruche says which.

## Limits and memory guard

- `RUCHE_NICE` is added to Ruche's own niceness; `RUCHE_IO_PRIORITY` and `RUCHE_CPU_CORES` are set
  before the runner starts. Everything the runner starts, jobs included, inherits them.
- With `RUCHE_RAM_LOW_MB` / `RUCHE_RAM_HIGH_MB` the memory guard samples the available memory every
  `RUCHE_WATCHDOG_INTERVAL_SECS`. Under the low value it pauses the job process
  (`RUCHE_RUNNER_WORKER_NAME`) of the runners Ruche started, with everything it started, and resumes
  it at the high value. It never pauses a process that is not below a runner of this Ruche, and never
  the runner's own listener (it must keep its session). `RUCHE_PAUSE_MAX_SECS` ends a pause that lasts
  too long; the guard then stays quiet until the memory has recovered once.
- `RUCHE_JOB_MAX_SECS` stops a job that runs too long (checked every `RUCHE_POLL_INTERVAL_SECS`).

## Checking the sandbox

At start Ruche runs `RUCHE_RUNNER_CHECK_ARGS` in the sandbox and refuses to start if that fails, with
the reason. To look by hand at what a job can see or reach:

```
RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche sandbox-exec /usr/bin/id
RUCHE_ENV_FILE=/path/to/ruche.env /path/to/ruche sandbox-exec /usr/bin/curl http://127.0.0.1:<port>
```

With `RUCHE_SANDBOX_NET=pasta` the second command must fail for a service listening on the host
loopback. With `host` it succeeds, which is why Ruche warns at start.
