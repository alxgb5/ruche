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
