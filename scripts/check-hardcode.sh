#!/usr/bin/env bash
# Fails when the program source holds a hardcoded value: absolute path, URL, IPv4 address,
# port number, secret-like string. Test files (tests.rs, testutil.rs) are not scanned.
#
# One closed exception: in `sandbox.rs` (directly in the scanned directory, nowhere else), a line
# that carries `// hardcode-ok: <reason>` may hold the literals "/proc", "/dev", "/dev/shm", "/tmp"
# and "/etc/resolv.conf", the structural mount points of the sandbox. Those literals are removed from
# such a line before it is scanned; every other value on it, and the same marker anywhere else or with
# another path, is still refused.
# Usage: scripts/check-hardcode.sh [source-dir]      scripts/check-hardcode.sh --self-test
set -euo pipefail

# File (inside the scanned directory) where the marker has an effect.
MARKED_FILE=sandbox.rs

scan() {
  local dir="$1" status=0 file body
  while IFS= read -r file; do
    # Comment-only lines are skipped.
    body=$(grep -vE '^[[:space:]]*//' "$file" || true)
    if [ "$file" = "$dir/$MARKED_FILE" ]; then
      body=$(printf '%s\n' "$body" | sed -E '/hardcode-ok: [^ ]/ s#"/(proc|dev/shm|dev|tmp|etc/resolv\.conf)"#""#g')
    fi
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
  # Accepted: ordinary code, a comment, and the four marked mount points in sandbox.rs.
  printf 'fn ok() { let x = "RUCHE_NAME"; let r = "/health"; let f = format!("{:02}:{:02}", 1, 2); }\n// "/etc/passwd" in a comment\n' > "$tmp/good.rs"
  cat > "$tmp/$MARKED_FILE" <<'GOOD'
a.extend(["--proc".into(), "/proc".into()]); // hardcode-ok: structural sandbox mount point
a.extend(["--dev".into(), "/dev".into()]); // hardcode-ok: structural sandbox mount point
a.extend(["--tmpfs".into(), "/dev/shm".into()]); // hardcode-ok: structural sandbox mount point
a.extend(["--tmpfs".into(), "/tmp".into()]); // hardcode-ok: structural sandbox mount point
GOOD
  scan "$tmp" 2>/dev/null || { echo "self-test: clean files were refused" >&2; return 1; }
  rm -f "$tmp"/*.rs

  local n=0 name line
  # Refused: a violation in an ordinary file.
  while IFS= read -r line; do
    printf '%s\n' "$line" > "$tmp/bad.rs"
    if scan "$tmp" 2>/dev/null; then echo "self-test: not detected: $line" >&2; return 1; fi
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
let m = "/proc"; // hardcode-ok: structural sandbox mount point
let m = "/dev/shm"; // hardcode-ok: structural sandbox mount point
let m = "/etc/resolv.conf"; // hardcode-ok: structural sandbox mount point
CASES
  rm -f "$tmp"/*.rs
  # Refused: the marker in sandbox.rs, but with a path outside the closed list, a longer path,
  # another hazard on the same line, no reason, or no marker.
  while IFS= read -r line; do
    rm -f "$tmp"/*.rs
    printf '%s\n' "$line" > "$tmp/$MARKED_FILE"
    if scan "$tmp" 2>/dev/null; then echo "self-test: not detected in $MARKED_FILE: $line" >&2; return 1; fi
    n=$((n+1))
  done <<'CASES'
let m = "/etc"; // hardcode-ok: structural sandbox mount point
let m = "/etc/resolv.conf.d/x"; // hardcode-ok: structural sandbox mount point
let m = "/etc/resolv.conf";
let m = "/tmp/data"; // hardcode-ok: structural sandbox mount point
let m = "/dev/null"; // hardcode-ok: structural sandbox mount point
let m = ("/proc", "/var/x"); // hardcode-ok: structural sandbox mount point
let m = ("/proc", "https://example.org"); // hardcode-ok: structural sandbox mount point
let m = "/proc"; // hardcode-ok:
let m = "/proc";
CASES
  # Refused: the marker in a file of a sub directory named like the allowed one.
  rm -f "$tmp"/*.rs; mkdir -p "$tmp/sub"
  printf 'let m = "/proc"; // hardcode-ok: structural sandbox mount point\n' > "$tmp/sub/$MARKED_FILE"
  if scan "$tmp" 2>/dev/null; then echo "self-test: marker accepted in a nested $MARKED_FILE" >&2; return 1; fi
  n=$((n+1))
  echo "hardcode check self-test: $n violations detected, clean files and the closed exception accepted"
}

if [ "${1:-}" = "--self-test" ]; then self_test; exit $?; fi
dir="${1:-src}"
if scan "$dir"; then echo "hardcode check: ok ($dir)"; else exit 1; fi
