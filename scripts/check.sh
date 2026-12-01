#!/usr/bin/env bash
# Local gate before every pull request (no CI yet). Runs the whole suite ONCE, not in a loop.
# Output is pasted in the pull request as proof.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p .tmp
export TMPDIR="$PWD/.tmp"
trap 'rm -rf "$PWD/.tmp"/* 2>/dev/null || true' EXIT

step() { printf '\n== %s\n' "$1"; }

step "cargo fmt --check";             cargo fmt --check
step "cargo clippy -D warnings";      cargo clippy --all-targets -j 2 -- -D warnings
step "cargo test"
cargo test -j 2 2>&1 | tee "$TMPDIR/test.log" | grep -E '^(test result|error|warning)|FAILED|panicked'
step "hardcode check (self-test)";    scripts/check-hardcode.sh --self-test
step "hardcode check";                scripts/check-hardcode.sh
step "env doc check";                 scripts/check-env-doc.sh
step "privacy check (self-test)";     scripts/check-privacy.sh --self-test
step "privacy check";                 scripts/check-privacy.sh
step "commit identities (self-test)"; scripts/check-commits.sh --self-test
step "commit identities";             scripts/check-commits.sh
step "memory, speed, clean stop";     scripts/check-rss.sh
step "lock, reload, self-test";       scripts/check-supervision.sh
step "compose file (self-test)";      scripts/check-compose.sh --self-test
step "compose file";                  scripts/check-compose.sh
printf '\nALL CHECKS PASSED\n'
