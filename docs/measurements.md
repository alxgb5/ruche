# Measurements

Numbers behind the choices of `SPEC.md`. Each one can be reproduced; the method is given.

## HTTP client (M1 decision)

Method: three throwaway programs with the same release profile as Ruche (`opt-level = "s"`,
LTO, `panic = "abort"`, stripped), built with the same toolchain. Each one does a single HTTPS
`GET` to the public GitHub API (`/zen`, no token) and then reads its own resident set size
(`VmRSS` in the process status file).

| Program | Binary size | RSS after one HTTPS request |
|---|---|---|
| Async runtime only, no HTTP client (baseline) | 330 KiB | 2.4 MiB |
| `ureq` 3 (blocking, rustls) | 1.6 MiB | 4.2 MiB |
| `reqwest` 0.13 (async, rustls, default features off) | 2.7 MiB | 4.9 MiB |

Decision: **`reqwest` with rustls**. It fits the async stack (axum, tokio), its extra cost over
`ureq` is about 1 MiB of binary and 0.7 MiB of memory, and the 30 MB budget is far away. `octocrab`
was not measured: it builds on `reqwest`-class dependencies, so it cannot be smaller, and Ruche uses
six endpoints that a thin typed wrapper covers.

## Ruche itself (M1)

Measured by `scripts/check-rss.sh` (release build, UI on, one login and one dashboard request done):

| Item | Budget | Measured |
|---|---|---|
| Idle resident memory | 30 MB | 4.7 MiB with the GitHub client (M1 alone: 3.0 MiB). Binary 3.1 MiB (M1 alone: 807 KiB) |
| First page (login page) | 1 s | 0.3 ms (local request) |
| Stop on SIGTERM | 5 s | under 1 s, exit code 0 |

The script prints the figures on every run; the pull request of each milestone holds the output.
These figures are for the UI only, with no runner supervised yet. They are measured with the
release build with the GitHub client linked in (the GitHub address of the
check is unreachable, so the list fails to load at start).

## Repository list against the real GitHub API (M2)

Measured by `scripts/e2e-real-list.sh` and the ignored test `tests/real_github.rs`, with a read-only
token on a real account (85 repositories, one page of 100):

| Item | Measured |
|---|---|
| First call to GitHub (whole list) | about 0.9 s |
| Revalidation of the same list (`If-None-Match`) | about 0.7 s (network round trip, no change) |
| Dashboard with the list, served from memory | under 1 ms |

GitHub alone takes close to a second, which is why the list is loaded at start and kept in memory
(`RUCHE_GITHUB_REPO_LIST_TTL_SECS`): the first page after a start is not slowed by it.

## Connecting a repository, against the real GitHub API (M3)

Measured by `scripts/e2e-real-connect.sh` on a throwaway private repository, with a token limited to
that repository, the official runner 2.338.2, `RUCHE_SANDBOX=none` (see below), one idle runner wanted:

| Step | Measured |
|---|---|
| *Connect* clicked, runner shown idle on the dashboard | 4.9 s (budget 60 s) |
| GitHub lists the runner as online | yes |
| Ruche's own memory with one idle runner (the runner process is separate) | 6.0 MiB (budget 30 MB) |
| Workflow run pushed afterwards | succeeded, on a Ruche runner |
| Replacement runner idle after the job | yes (the finished runner is gone from GitHub) |
| Ruche stopped (SIGTERM) | exit code 0, no runner left on GitHub, no slot directory left, repository kept in the state file |
| Ruche started again | runner idle again after 4.6 s, without any click |
| *Disconnect* clicked | nothing left on GitHub, nothing left in the slot directories, repository gone from the state file, nothing created afterwards |

What the probe job printed (the workflow of the throwaway repository counts, it never prints a value):

```
JIT_ENV_VISIBLE_IN_PROCESSES=1       the JIT variable is readable in the listener's environment
ROOT_FILE_READABLE=.runner           the three registration files are readable in the runner root
ROOT_FILE_READABLE=.credentials
ROOT_FILE_READABLE=.credentials_rsaparams
RUCHE_VARS_VISIBLE=0                 none of Ruche's own variables reaches the job
```

The probe workflow lives on the `e2e-src` branch of the throwaway repository and only reacts to a
push on the `e2e` branch:

```yaml
on: { push: { branches: [e2e] } }
jobs:
  probe:
    runs-on: [self-hosted, <the label given to the runners>]
    steps: [ hello, then count the processes whose environment holds the JIT variable,
             the registration files readable from the runner root, and RUCHE_* variables ]
```

Limit of this measurement: the development environment does not allow `bwrap` to create
namespaces, so this run used `RUCHE_SANDBOX=none` (an isolated copy of the runner per slot, made of
hard links). The same script runs with `RUCHE_TEST_SANDBOX=bwrap` on a host that allows it. The whole scenario
was run twice, with the same result.

## Limits on the real runner (M4a)

Same scenario as above (`scripts/e2e-real-connect.sh`, no sandbox), with `RUCHE_NICE=10`,
`RUCHE_CPU_CORES=2,3`, `RUCHE_IO_PRIORITY=idle`, the memory guard on (thresholds far from the host's
real memory, so it stays idle), `RUCHE_JOB_MAX_SECS=120`:

| Item | Measured |
|---|---|
| Niceness of the official runner process | 19 (Ruche's own was 10, plus 10, capped at 19) |
| CPU cores of the official runner process | 2-3 |
| What a workflow job printed | `JOB_NICE=19`, `JOB_CPUS=2-3`: the job inherits the limits |
| Ruche's own memory with one idle runner and the guard on | 6.0 MiB |
| Connect to idle runner | 5.3 s |
| Rest of the scenario (job, replacement, stop, restart, disconnect) | same result as before |

On the release binary (`scripts/check-supervision.sh`): a second instance on the same data directory
leaves with code 0 and an empty error output; `SIGHUP` applies a valid change and refuses an invalid one
while Ruche keeps serving; a sandbox program that refuses to start stops Ruche with exit code 1 and the
reason.

## Ruche at the end of M5 (measured by `scripts/check-rss.sh`)

Release build with the live UI, the updater, the GitHub App flow, the encrypted store and the redesign, one
login and one dashboard request done, one runner supervised:

| Item | Budget | Measured |
|---|---|---|
| Idle resident memory | 30 MB | 5.4 MiB |
| Binary | none | 3.9 MiB |
| First page | 1 s | 0.2 ms (local request) |
| Stop on SIGTERM, a live stream open | 5 s | under 1 s, exit code 0 |
| Stylesheet | about 15 KB | 7 KB |
