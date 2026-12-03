# Contributing to Ruche

Thank you for looking. Ruche is small on purpose; the best contributions keep it that way.

## Before you start

- Read the `README.md` (what it is, what it is not) and skim `SPEC.md`: it is the design, and a change
  that contradicts it needs the spec changed first, in the same pull request.
- For anything bigger than a fix, open an issue first so that we agree on the shape.
- Security problems go through `SECURITY.md`, **not** a public issue.

## Build and check

You need Rust through `rustup` (`rust-toolchain.toml` picks the version; the oldest one that must
work is `rust-version` in `Cargo.toml`), `bubblewrap`, `curl` and `python3` for the full gate.

```sh
cargo build --release -j 2
scripts/check.sh              # the gate: run it once before opening a pull request
```

`scripts/check.sh` runs formatting, `clippy` with warnings as errors, the tests, a check that no
value is hardcoded in the source, that every `RUCHE_*` variable is documented in both `.env.example`
and `SPEC.md`, that no personal data or secret is in the tree, the memory and speed budget, and a
run of the release binary (start, reload, lock, shutdown, first setup). It also checks that
`docs/configuration.md` was regenerated after a change of `.env.example`
(`scripts/config-reference.py`) and that every document has its place on the site
(`site/README.md`). While you work, run only the
tests of the module you change (`cargo test --lib -- module::`); do not loop the whole suite.

It also checks the commits of your branch against `origin/main` (`scripts/check-commits.sh`): no commit
may name an agent or carry an internal id. To make it enforce who may author and commit, set
`CHECK_COMMIT_IDENTITY` to the allowed identities as `Name <email>` (several, separated by `;`); unset,
only the name rule applies. `CHECK_COMMIT_BASE` changes the branch to compare with.

Tests that need a temporary directory use the one helper in `src/testutil.rs`, which removes it. Tests
must never pause or kill a process they did not start: use a fake process with an exact name.

## The rules that make Ruche what it is

1. **Nothing hardcoded.** No path, URL, name, port, limit or password in the source. A setting is an
   environment variable `RUCHE_*`, documented in `.env.example` and `SPEC.md`; a required one makes
   Ruche refuse to start with a message that names it. Suggested values live in `.env.example` only.
2. **No secret anywhere it should not be.** Never in the repository, a log, an error message, a file in
   clear or the git history. Secrets are `Secret` values (they print as `[redacted]`); new secrets are
   added to the redaction.
3. **No personal data** in the repository: no e-mail, name of a person, internal id, machine path or
   address. Examples use `example.test` hosts, documentation addresses (`192.0.2.x`) and placeholder paths.
4. **The official runner is kept.** Ruche starts and stops it; it never reimplements its protocol.
5. **Only touch what Ruche started.** Signals go to PIDs or process groups Ruche spawned, never to a
   process found by name.
6. **Say what is not proven.** A pull request states what was run, what was only reasoned about and
   what could not be checked. A result that was not observed is not reported as done.

## Pull requests

- Small, one subject, with tests for what changes (and a test that fails without the fix for a bug).
- Describe what, why, the proof (the output of `scripts/check.sh`, a real run if the change touches
  GitHub or the sandbox) and what is not proven.
- Update `SPEC.md`, `.env.example` and the pages of `docs/` that the change touches.
- Add a line under *Unreleased* in `CHANGELOG.md` for what a user would notice, and under
  *Migration* for anything they must do or can no longer undo (`docs/state-formats.md`).
- Open it as a draft; mark it ready when `scripts/check.sh` passes. CI runs the same script on the
  pull request. A change is merged after review and
  with the maintainer's approval, never with a failing check.
- Commits and pull requests are written in English.

## Reporting a result from a real run

The scripts `scripts/e2e-real-*.sh` run against GitHub with a throwaway repository and a token you
give them in variables (see the header of each script). If you ran one, the numbers and what you saw
are very welcome in an issue; **remove tokens, names of private repositories and addresses first**.
