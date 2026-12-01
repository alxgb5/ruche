#!/usr/bin/env bash
# Fails when the program source holds a hardcoded value: absolute path, URL, IPv4 address,
# port number, secret-like string. Test files (tests.rs, testutil.rs) are not scanned.
# A line that ends with `// hardcode-ok: <reason>` is accepted: only for the structural mount
# points of the sandbox (proc, dev, tmp), which are part of its model and not settings.
# Usage: scripts/check-hardcode.sh [source-dir]      scripts/check-hardcode.sh --self-test
set -euo pipefail

scan() {
  local dir="$1" status=0 file
  while IFS= read -r file; do
    # Comment-only lines are skipped.
    local body
    # Comment-only lines and lines marked `hardcode-ok:` (a reason must follow) are skipped.
    body=$(grep -vE '^[[:space:]]*//|hardcode-ok: [^ ]' "$file" || true)
    check() { # label, regex
      local hits
      hits=$(printf '%s\n' "$body" | grep -nE "$2" || true)
      if [ -n "$hits" ]; then
        printf 'hardcoded value (%s) in %s:\n%s\n' "$1" "$file" "$hits" >&2
        status=1
      fi
    }
    check "absolute path" '"/(etc|var|usr|home|tmp|proc|opt|dev|sys|root|run|bin|sbin|lib|lib64|mnt|srv|boot)(/[^"]*)?"'
    check "URL" '[A-Za-z][A-Za-z0-9+.-]*://[^" ]'
    check "IPv4 address" '(^|[^0-9.])[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}($|[^0-9.])'
    check "host name" 'localhost'
    check "port number" '[A-Za-z0-9\]):][0-9]*:[0-9]{2,5}([^0-9}]|$)|"[0-9]{4,5}"'
    check "secret-like string" 'gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|"[A-Za-z0-9+/_-]{40,}"'
    check "literal credential" '(password|passwd|secret|token)[a-z_]* *[:=] *"[^"]+"'
  done < <(find "$dir" -type f -name '*.rs' ! -name 'tests.rs' ! -name 'testutil.rs' | sort)
  return $status
}

self_test() {
  local tmp
  tmp=$(mktemp -d "${TMPDIR:-.}/hardcode-selftest.XXXXXX")
  trap 'rm -rf "$tmp"' RETURN
  printf 'fn ok() { let x = "RUCHE_NAME"; let r = "/health"; let f = format!("{:02}:{:02}", 1, 2); }\n// "/etc/passwd" in a comment\nlet m = "/proc"; // hardcode-ok: structural sandbox mount point\n' > "$tmp/good.rs"
  scan "$tmp" 2>/dev/null || { echo "self-test: clean file was refused" >&2; return 1; }
  local n=0 bad
  while IFS= read -r bad; do
    rm -f "$tmp"/*.rs; printf '%s\n' "$bad" > "$tmp/bad.rs"
    if scan "$tmp" 2>/dev/null; then echo "self-test: not detected: $bad" >&2; return 1; fi
    n=$((n+1))
  done <<'CASES'
let p = "/var/lib/data";
let u = "https://example.org/api";
let a = "10.1.2.3";
let h = "localhost";
let b = "0.0.0.0:8080";
let t = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
let s = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOP1234";
let password = "hunter2";
let m = "/proc";
let m = "/proc"; // hardcode-ok:
CASES
  echo "hardcode check self-test: $n violations detected, clean file accepted"
}

if [ "${1:-}" = "--self-test" ]; then self_test; exit $?; fi
dir="${1:-src}"
if scan "$dir"; then echo "hardcode check: ok ($dir)"; else exit 1; fi
