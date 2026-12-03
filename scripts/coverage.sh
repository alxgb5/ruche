#!/usr/bin/env bash
# Line coverage of the tests that need no account, per source file. Optional: not part of scripts/check.sh.
# Needs the llvm-tools component: rustup component add llvm-tools-preview
# Usage: scripts/coverage.sh
set -euo pipefail
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
tools="$(rustc --print sysroot)/lib/rustlib/$host/bin"
[ -x "$tools/llvm-cov" ] || { echo "coverage: add the llvm-tools-preview component first" >&2; exit 1; }

out="$PWD/target/coverage"
rm -rf "$out/profiles"
mkdir -p "$out/profiles" .tmp
export TMPDIR="$PWD/.tmp" CARGO_TARGET_DIR="$out" RUSTFLAGS="-C instrument-coverage"
export LLVM_PROFILE_FILE="$out/profiles/%p-%m.profraw"

cargo test -j 2 --lib --test log 2>&1 | tee "$out/test.log" | grep -E '^(test result|error)|FAILED|panicked'
mapfile -t programs < <(sed -n 's/^ *Running [^(]*(\(.*\))$/\1/p' "$out/test.log")
objects=("${programs[0]}")
for program in "${programs[@]:1}"; do objects+=(-object "$program"); done
"$tools/llvm-profdata" merge -sparse "$out"/profiles/*.profraw -o "$out/all.profdata"
"$tools/llvm-cov" report "${objects[@]}" -instr-profile="$out/all.profdata" \
  -ignore-filename-regex='(registry|rustc|toolchain|/tests/|tests\.rs|testutil\.rs)'
