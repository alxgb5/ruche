# Security review

A review of every row of the threat model in `SPEC.md` §8 against the code and the checks, written by
the author of the code and then examined by an independent reviewer on each milestone (the reviews are
in the pull requests). It lists what is shown, how, and what is not. It is not an audit.

## Method

For each threat: the mitigation in the code, the test or run that exercises it, and the limit.
`scripts/check.sh` runs all the tests and the release-binary checks. Real-environment runs are the
`scripts/e2e-real-*.sh` scripts, which need a throwaway repository and a token.

## Threats

| Threat | Mitigation | Shown by | Limit |
|---|---|---|---|
| A job reads host files | `bwrap`: read-only system, cleared environment, only the slot directories writable | sandbox builder tests (every mount, every environment variable); a reviewer's runs with a real `bwrap` | the author's host forbids nested namespaces: the real-`bwrap` runs were done by the reviewer |
| A job reads Ruche's secrets | not in the job environment; data directory, env file, log file, secret files and the store key refused as binds (read-only and writable, parent, same, child, through a link) | config tests for each case; release-binary check; a reviewer's real `bwrap` run showing the token unreachable | |
| A job acts as the root of its namespace and changes the sandbox's mounts | `--cap-drop ALL`; behind `pasta`, a further user namespace with Ruche's own user and group | sandbox builder tests; the release workflow runs a job in the image behind `pasta` and checks its user, its capabilities and an unpack | before this, jobs behind `pasta` were user 0 with every capability of that namespace |
| A job reaches the UI or local services | `RUCHE_SANDBOX_NET=pasta` (own loopback), start-up probe that a listener on the host loopback is NOT reachable | self-test tests with fake `pasta`; reviewer's real `pasta` runs | with `host` the loopback is reachable (warned at start). **`pasta` cuts off the loopback only**: a job still reaches everything else the host or container reaches, such as the other containers of its Docker network, the local network and the cloud metadata address (169.254.169.254). Give Ruche a network with nothing else on it and connect trusted repositories only |
| A job steals the JIT configuration | single use, runner deleted after its job | tests of the lifecycle; real run | readable by the job during its life (documented) |
| A job tampers with the runner or the next jobs | runner directory read-only, slot directories wiped | lifecycle tests; real runs; update keeps the old directory while a slot runs from it (reviewer's `bwrap` proof) | **`persistent` mode**: its work directory is shared by successive jobs and its credential files (`.credentials`, the private key) are readable by a job, so one job can tamper with the next and act as the runner: use it only for repositories you trust, or use `jit` |
| A job exhausts RAM or CPU | cores, niceness, memory guard (pauses only job processes below our slots, never the listener), job time limit | watchdog and runner tests with fake processes; a real run showing the limits inherited | the guard was exercised with fake values and processes, not with a real memory squeeze |
| Guessing the UI password | loopback default, explicit non-loopback switch, per-source and global throttling, slow salted hash for a stored password, one check at a time | throttle tests, setup tests, real-browser replays by the reviewer | |
| CSRF, clickjacking | session token, `Origin` check (a missing or `null` Origin only with `Sec-Fetch-Site: same-origin`), `SameSite=Strict`, CSP `frame-ancestors 'none'`, referrer policy `same-origin` | tests for each combination; the `Origin: null` bug found in a real Chromium and fixed | |
| XSS through runner output or names | maud escapes; output shown as text; no inline script; htmx without `eval` | escaping tests; CSP test of the pages | |
| Secret leaks in logs, errors, files, git | `Secret` type, redaction (grows at run time with tokens), error scrubbing, local scan | redaction tests, the privacy and hardcode checks, greps for the token in logs, console and store in the real runs | |
| Compromised runner release | the SHA-256 of the release notes only detects corruption of the archive | updater tests (no hash, two hashes, wrong hash, unsafe archive, links that climb out) | **a compromised release stays a risk**: the updater is opt-in |
| Over-wide token | token mode: fine-grained, `_FILE`; App mode: three repository permissions, the user picks repositories | docs; manifest content test | |
| Orphan runners on GitHub | pending-cleanup list, reconciliation at start, sweep at disconnect | tests; real runs: nothing left on GitHub | |
| Forged or replayed return from GitHub | single-use random `state`, PKCE, nothing asked of GitHub without a valid state | flow tests incl. wrong-kind, reused, expired state | **not yet run against the real GitHub** |
| Stolen store file | ChaCha20-Poly1305, key in its own file | store tests (no clear text, wrong key, tampering) | a key generated next to the data protects against a copy of the file only |
| Race that undoes a disconnection | one lock for every store change, generation checked under it | tests that fail without the lock, replayed by the reviewer | |
| First setup taken by someone else | console-only code, single use, throttled | setup tests, release-binary check | anyone who reads the console or container log |
| The settings page used to run or open something | a closed list of load and limit variables; a name outside it is refused at write and at read; the environment wins | settings tests, release-binary check (a forged post, a hand-made file) | |
| The first runner installed is not the official one | same check as the updater (SHA-256 of the release notes, safe unpacking), nothing is kept on failure | updater tests, release-binary check, a reviewer's real installation | same limit as a compromised runner release, here on by default when the runner directory is empty |
| A job uses the DNS forwarding to reach something else | one address given by the environment, forwarded by `pasta` to the host's resolver | sandbox builder tests | a job can ask the host's resolver anything it answers, internal names included |
| The container is easier to leave than a default one | not privileged, no added capability; jobs still run in `bwrap` | the Compose check requires the options, so that they are not changed unnoticed | `seccomp`, `apparmor` and `systempaths` are `unconfined`: dedicate the host to CI (`docs/docker.md`) |
| "Prepare CI" changes more than asked | only `runs-on` is rewritten and the result parsed again; writes only to a branch Ruche names; draft pull request; never merges; same CSRF protection | rewrite tests (an unsafe change is refused as a whole), branch tests, page tests | never run against the real GitHub; the optional rights let the App write workflow files |
| "Prepare CI" sends outside contributors' code to your machine | warning on a public repository and an explicit box to accept it, checked again on the server | page tests | the choice stays yours: GitHub advises against self-hosted runners on public repositories |
| The notice of a new release misleads | off unless an address is given; reads only, no credential, bounded answer; the link must use the protocol of that address; nothing is installed | release check tests | whoever controls that address chooses the version and link shown |
| A release built or replaced by someone else | tags `v*` reserved by a repository rule; write access only in the job that waits for a reviewer; actions pinned by commit; provenance attestations; draft until published | release script self-test; the builds run on pull requests | published once, for the candidate `0.1.0-rc.1`; **never for a stable release** (moving the `X.Y` tags has not run), and `gh attestation verify` has not been tried; the maintainer can bypass the review; whatever acts in the maintainer's name (a token, a connected tool) has the maintainer's rights; attestations say where a file was built, not that its source is safe |

## Code and dependencies

- `unsafe` appears only in `src/proc.rs` (signals, `flock`, CPU affinity), each use small and
  commented. No other crate-level `unsafe`.
- Non-test `unwrap`/`expect`: three, all on the system random source or a constructor invariant.
- Network clients never follow redirects to another address with a credential; the updater refuses a
  redirect to another protocol; the GitHub client refuses `Link` headers outside the API address.
- Archives are unpacked entry by entry (no absolute path, no `..`, no escaping link after real
  resolution, no hard link or device, bounded size).
- Dependencies are audited by the `dependency audit` job of the CI (every pull request and weekly).
- **Not done**: a fuzzing run of the archive and HTTP parsers.

## Open items of 0.1.0

These items are known and not closed by the 0.1.0 release.

1. The independent review of the rows added since the first review (settings page, first runner
   installation, DNS forwarding, the Compose security options, "Prepare CI", release notice, release
   chain).
2. A real renewal of the user token of the GitHub App (after several hours).
3. A proven Docker and Coolify deployment (`docs/docker.md` says what was not reported).
4. The archive and HTTP parsers have not been fuzzed. The dependency audit must be green on `main`
   before the tag (it is not part of the gate).
