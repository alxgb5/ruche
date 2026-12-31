#!/usr/bin/env bash
# Fails when a tracked (or new, not ignored) file holds personal data or a secret:
# e-mail address, personal path, agent or internal name, internal id, token, private key, IP address.
# Usage: scripts/check-privacy.sh [dir]     scripts/check-privacy.sh --self-test
set -euo pipefail

scan_files() { # reads file names on stdin
  local status=0 file
  while IFS= read -r file; do
    [ -f "$file" ] || continue
    check() {
      local hits
      hits=$(grep -nEI${4:-} "$2" "$file" | grep -vE "$3" || true)
      if [ -n "$hits" ]; then printf 'privacy check (%s) in %s:\n%s\n' "$1" "$file" "$hits" >&2; status=1; fi
    }
    check "e-mail address" '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' 'users\.noreply\.github\.com'
    check "personal path" '/home/[a-z]|/Users/[A-Za-z]|/var/lib/[a-z]' '^$'
    check "agent or internal name" "$(cat "$(dirname "$0")/agent-names.regex")" '^$' i
    check "internal id" '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}' '^$'
    check "token or key" 'gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|-----BEGIN [A-Z ]*PRIVATE KEY|AKIA[0-9A-Z]{16}|xox[baprs]-[A-Za-z0-9-]{10,}' '^$'
    check "IP address" '(^|[^0-9.])[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}($|[^0-9.])' '(^|[^0-9.])(127\.0\.0\.1|0\.0\.0\.0|169\.254\.[0-9]+\.[0-9]+|192\.0\.2\.[0-9]+|198\.51\.100\.[0-9]+|203\.0\.113\.[0-9]+)($|[^0-9.])'
  done
  return $status
}

self_test() {
  local tmp
  tmp=$(mktemp -d "${TMPDIR:-.}/privacy-selftest.XXXXXX")
  trap 'rm -rf "$tmp"' RETURN
  printf 'contact: noreply@users.noreply.github.com, bind 127.0.0.1\n' > "$tmp/good.txt"
  printf '%s\n' "$tmp/good.txt" | scan_files 2>/dev/null || { echo "self-test: clean file was refused" >&2; return 1; }
  local n=0 bad
  while IFS= read -r bad; do
    printf '%s\n' "$bad" > "$tmp/bad.txt"
    if printf '%s\n' "$tmp/bad.txt" | scan_files 2>/dev/null; then echo "self-test: not detected: $bad" >&2; return 1; fi
    n=$((n+1))
  done <<'CASES'
mail someone@example.org
path /home/someone/project
path /var/lib/service/data
name Natsu
name Gabriel
name agent-0123abcd-1111
id 123e4567-e89b-12d3-a456-426614174000
key ghp_abcdefghijklmnopqrstuvwxyz0123456789
key -----BEGIN OPENSSH PRIVATE KEY-----
ip 192.168.1.20
CASES
  echo "privacy check self-test: $n violations detected, clean file accepted"
}

if [ "${1:-}" = "--self-test" ]; then self_test; exit $?; fi
cd "${1:-.}"
# The check scripts hold the patterns and their test fixtures, LICENSE holds the copyright holder, the lock file holds hashes.
if git ls-files -co --exclude-standard | grep -vE '^(LICENSE|Cargo\.lock|scripts/(check-[a-z-]+\.sh|agent-names\.regex))$' | scan_files; then
  echo "privacy check: ok"
else
  exit 1
fi
