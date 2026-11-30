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
| Idle resident memory | 30 MB | 3.0 MiB (807 KiB binary) |
| First page (login page) | 1 s | 0.3 ms (local request) |
| Stop on SIGTERM | 5 s | under 1 s, exit code 0 |

The script prints the figures on every run; the pull request of each milestone holds the output.
These M1 figures are for the UI only, with no runner supervised yet.
