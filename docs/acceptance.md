# Acceptance criteria: what is shown and what is not

The five criteria of `SPEC.md` §0, with the test or run behind each one and what was **not**
shown. "Reviewer" means the independent reviewer of the pull request, who replayed the points
on her own host (real `bubblewrap`, `pasta`, a real browser).

## 1. New machine: variables, start, sign in, see repositories, Connect, runner online in under a minute, a workflow runs

- Shown: with a read-only token the repositories appear on the first page (real GitHub, M2); on a
  throwaway repository *Connect* gave an idle runner in about 5 s and a workflow ran on it (real
  GitHub, `scripts/e2e-real-connect.sh`, sandbox off because the development host forbids nested
  namespaces); the same in `persistent` mode with a runner configured by hand
  (`scripts/e2e-real-persistent.sh`: idle in 3 s, a job succeeded, restart after a kill, clean stop).
- Shown by the reviewer, on her own host: `ruche run` in `persistent` mode with a **fake** runner (no
  GitHub) under a real `bwrap` and `pasta` (registration read-only, work directory kept, restart, nice
  inherited, clean stop), and three targeted proofs for the updater (see the table below).
- Run on the real GitHub through the **GitHub App**, with real `bwrap` and `pasta` (replay by the
  reviewer): App created from Ruche, sign-in, installation on one throwaway repository, an idle
  runner in 6 s, the disposable runner replaced. The author then read on the GitHub API a workflow
  succeeding there in about 9 s.
- Shown by the reviewer in a separate review: the first runner installed from the real release
  (2.338.2).
- Reported by the maintainer, without details: a workflow succeeded on a Coolify deployment.
- **Not shown**: the full scenario by the author; the renewal of the user token of the App after
  several hours (tested against a mock only).

## 2. Survives a reboot (no root, no systemd)

- Shown: the instance lock (a second `ruche run` on the same data directory leaves silently with
  exit code 0, on the release binary), recovery of the state and of the leftovers at start (tests and
  a real run: stop, restart, the connection is served again without a click), the cron lines in
  `docs/operations.md`.
- **Not shown**: a real reboot of a host with the cron lines (it depends on whether the host keeps
  user cron jobs after logout; the page says to test it once).

## 3. Disconnect cleans GitHub and the disk

- Shown: real run, `Disconnect` leaves nothing on GitHub, nothing in the slot directories, nothing in
  the state file, nothing created again afterwards; tests of the failure paths (a runner that cannot
  be deleted is kept and retried). With the App: slot directories empty and token revoked; the
  author read on the GitHub API that no runner was left.

## 4. Under 30 MB at idle, first page under 1 s

- Shown, by `scripts/check-rss.sh` on every run of the gate: idle resident memory 5.4 MiB with the UI
  and one idle runner supervised (budget 30 MB), first page 0.2 ms, binary 3.9 MiB, stop in under a
  second. In the real runs Ruche's own memory with its runner supervised was 6 MiB (the runner process
  is separate and is not counted).
- Not shown: memory under many connected repositories and many simultaneous streams.

## 5. Clean shutdown, state recovered, restarts, authentication and CSRF, no secret in logs

- Clean shutdown: tests and the release-binary check (exit code 0, also with a live stream open, runners
  stopped, nothing left).
- State recovered, runners restarted: tests; real runs (killed runner started again, backoff, no hot
  loop).
- Authentication and CSRF: session, token, `Origin`, throttling, a hardened cookie: tests for each; the
  reviewer found in a real Chromium that the referrer policy broke sign-in (fixed, with tests).
- No secret in logs: the redactor covers every known secret including tokens obtained at run time;
  greps for the token in the log, the console and the store in the real runs found none; the privacy
  check scans the tree.

## Added since the first list

| Capability | Shown | Not shown |
|---|---|---|
| Live dashboard (event stream, htmx) | tests; a real Chromium replay by the reviewer (change appears without reload, no CSP violation) | long-running streams behind a buffering proxy |
| Runner updater | real run: official runner 2.338.0 to 2.338.2 in 8 s, same registration, online again (sandbox off); the reviewer proved three points under a real `bwrap`: the old directory kept for a running job, the version read inside the sandbox with a cleared environment, a chained-link archive refused (by the unpacking code, not inside a sandbox) | a complete update under `bwrap`; an update while a real job runs |
| GitHub App from the UI | tests against a mock (manifest, state, PKCE, renewal, races); a real replay (create, sign in, install, connect, disconnect) | a real renewal of the token |
| Settings and first setup | tests, release-binary check, reviewer's real-browser replay | |
| Redesign | every page looked at in a real browser by the reviewer in light; in dark the dashboard and the login page; on a 375 px mobile screen the dashboard | the other pages in dark and on mobile |
| Docker / Coolify | compose values checked on every change; deployed by the maintainer, who reports a successful workflow | a run of a job by the author (CI only builds and starts both images); the `-ci` image in use, volumes after a redeploy, the live page behind the proxy, memory: see `docs/docker.md` |
| "Prepare CI" | tests against a mock | the real GitHub |
| Release chain | `0.1.0-rc.1`: the workflow succeeded after the maintainer approved the `release` environment, immutable pre-release; the archive's checksum checked and its binary run (usage, `generate-key`); both image manifests readable without signing in | `gh attestation verify`; running the published images; installing from the archive up to a runner; the `X.Y` tags of a stable release |

## Before a stable release

See "Open items before a stable release" in `docs/security-review.md`. No release, tag or publication is made
without the maintainer's agreement.
