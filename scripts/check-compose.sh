#!/usr/bin/env bash
# Checks docker-compose.yml (and its local override) without Docker:
#  1. every variable it sets is a documented RUCHE_* variable of .env.example;
#  2. the values it writes for the container are a valid configuration for the release binary
#     (`ruche check-config`), with the container's paths moved into a temporary directory;
#  3. nothing in it looks like a secret (a token, a password, a key).
# What it cannot show: that Docker, Coolify, bubblewrap or pasta accept it (see docs/docker.md).
# Usage: scripts/check-compose.sh      scripts/check-compose.sh --self-test
set -euo pipefail
cd "$(dirname "$0")/.."

extract() { # compose-file -> lines KEY<TAB>VALUE of the environment of the ruche service
  python3 -I - "$1" <<'PY'
import re, sys
lines = open(sys.argv[1]).read().splitlines()
in_env = False
for line in lines:
    if re.match(r'^    environment:\s*$', line):
        in_env = True
        continue
    if in_env:
        m = re.match(r'^      ([A-Z][A-Z0-9_]*):\s*(.*?)\s*$', line)
        if m:
            v = m.group(2)
            if len(v) >= 2 and v[0] == v[-1] and v[0] in '"\'':
                v = v[1:-1]
            print(m.group(1) + "\t" + v)
        elif line.strip() and not line.lstrip().startswith('#'):
            in_env = False
PY
}

# Replaces ${NAME:-default} (nested allowed) by its default: nothing is set when this check runs.
resolve() {
  python3 -I -c '
import re, sys
v = sys.argv[1]
pat = re.compile(r"\$\{[A-Za-z_][A-Za-z0-9_]*:-([^${}]*)\}")
while True:
    n = pat.sub(lambda m: m.group(1), v)
    if n == v:
        break
    v = n
print(v)' "$1"
}

validate() ( # compose-file [more compose files merged after it] : prints problems, exits 1 on any
  local status=0 tmp name value pairs
  tmp=$(mktemp -d "${TMPDIR:-.}/compose-check.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  pairs="$tmp/pairs"; : > "$pairs"
  local f
  for f in "$@"; do extract "$f" >> "$pairs"; done
  # Later files win, as Compose merges them.
  python3 -I - "$pairs" > "$tmp/merged" <<'PY'
import sys
d = {}
for line in open(sys.argv[1]).read().splitlines():
    k, _, v = line.partition("\t")
    d[k] = v
for k, v in d.items():
    print(k + "\t" + v)
PY
  [ -s "$tmp/merged" ] || { echo "compose check: no environment found in $1" >&2; exit 1; }

  # What a container needs for the sandbox (see docs/docker.md): without it the start-up self-test fails.
  local opt
  for opt in seccomp=unconfined apparmor=unconfined systempaths=unconfined; do
    grep -q -- "- $opt" "$1" || { echo "compose check: security_opt $opt is missing" >&2; status=1; }
  done

  # Docker must not kill Ruche while it still waits for its runners.
  local stop grace
  stop=$(sed -n 's/^    stop_grace_period: *\([0-9][0-9]*\)s *$/\1/p' "$1" | head -n 1)
  grace=$(awk -F'\t' '$1 == "RUCHE_SHUTDOWN_GRACE_SECS" { v = $2 } END { print v }' "$tmp/merged")
  if [ -z "$stop" ]; then
    echo "compose check: stop_grace_period (in seconds, as 60s) is missing" >&2; status=1
  elif [[ "$grace" =~ ^[0-9]+$ ]] && [ "$stop" -le "$grace" ]; then
    echo "compose check: stop_grace_period ($stop s) must exceed RUCHE_SHUTDOWN_GRACE_SECS ($grace s)" >&2; status=1
  fi

  local documented; documented=$(grep -E '^RUCHE_[A-Z0-9_]+=' .env.example | cut -d= -f1 | sort -u)
  # The runner directory is EMPTY, as in a fresh container: Ruche installs the runner at its first start.
  mkdir -p "$tmp/data" "$tmp/opt/runner" "$tmp/bin"
  : > "$tmp/bin/bwrap"; : > "$tmp/bin/pasta"; chmod +x "$tmp/bin/bwrap" "$tmp/bin/pasta"
  local envs=()
  while IFS=$'\t' read -r name value; do
    case "$name" in RUCHE_*) ;; *) echo "compose check: $name is not a RUCHE_* variable" >&2; status=1; continue ;; esac
    printf '%s\n' "$documented" | grep -qx "$name" || { echo "compose check: $name is not documented in .env.example" >&2; status=1; }
    value=$(resolve "$value")
    case "$name" in
      RUCHE_DATA_DIR) value="$tmp/data" ;;
      RUCHE_RUNNER_DIR) value="$tmp/opt/runner" ;;
      RUCHE_BWRAP_PATH) value="$tmp/bin/bwrap" ;;
      RUCHE_PASTA_PATH) value="$tmp/bin/pasta" ;;
      RUCHE_BIND_ADDR) value="127.0.0.1:${value##*:}" ;;
    esac
    # A secret has no place here.
    case "$name" in
      *PASSWORD|*PASSWORD_FILE|*TOKEN|*TOKEN_FILE|*SECRET|*SECRET_FILE|*KEY_FILE)
        [ -z "$value" ] || { echo "compose check: $name must not be set in the compose file" >&2; status=1; } ;;
    esac
    [ -z "$value" ] || envs+=("$name=$value")
  done < "$tmp/merged"

  local bin=${RUCHE_CHECK_BIN:-target/release/ruche}
  if [ -x "$bin" ]; then
    local out
    # The public URL of a container behind Coolify is https; here it only has to be well formed.
    if ! out=$(env -i PATH="$PATH" "${envs[@]}" "$bin" check-config 2>&1); then
      printf 'compose check: the values written in the compose file are not a valid configuration:\n%s\n' "$out" >&2
      status=1
    fi
  else
    echo "compose check: $bin not built, the configuration itself was not checked" >&2
    status=1
  fi
  exit $status
)

self_test() {
  local tmp rc ok=0
  tmp=$(mktemp -d "${TMPDIR:-.}/compose-selftest.XXXXXX")
  expect() { # label want file...
    local label=$1 want=$2 rc=0; shift 2
    validate "$@" > /dev/null 2>&1 || rc=$?
    if { [ "$want" = ok ] && [ $rc -ne 0 ]; } || { [ "$want" = bad ] && [ $rc -eq 0 ]; }; then
      echo "compose check self-test: $label (wanted $want)" >&2; ok=1
    fi
  }
  expect "the real compose file passes" ok docker-compose.yml
  expect "the local override passes on top of it" ok docker-compose.yml docker-compose.local.yml
  # An undocumented variable, a secret and a broken value must each be caught.
  sed 's/^      RUCHE_MODE: jit$/      RUCHE_MODE: jit\n      RUCHE_NOT_A_THING: "1"/' docker-compose.yml > "$tmp/undocumented.yml"
  expect "an undocumented variable fails" bad "$tmp/undocumented.yml"
  sed 's/^      RUCHE_MODE: jit$/      RUCHE_MODE: jit\n      RUCHE_GITHUB_TOKEN: abc/' docker-compose.yml > "$tmp/secret.yml"
  expect "a secret in the file fails" bad "$tmp/secret.yml"
  sed 's/^      RUCHE_MODE: jit$/      RUCHE_MODE: sometimes/' docker-compose.yml > "$tmp/broken.yml"
  expect "an invalid value fails" bad "$tmp/broken.yml"
  sed '/^      RUCHE_DATA_DIR: /d' docker-compose.yml > "$tmp/missing.yml"
  expect "a missing required variable fails" bad "$tmp/missing.yml"
  sed '/systempaths=unconfined/d' docker-compose.yml > "$tmp/no-systempaths.yml"
  expect "a compose file without systempaths=unconfined fails" bad "$tmp/no-systempaths.yml"
  # Stopping: a missing or too short grace period of Docker.
  sed '/^    stop_grace_period: /d' docker-compose.yml > "$tmp/no-grace.yml"
  expect "a compose file without stop_grace_period fails" bad "$tmp/no-grace.yml"
  sed 's/^    stop_grace_period: .*/    stop_grace_period: 10s/' docker-compose.yml > "$tmp/short-grace.yml"
  expect "a stop_grace_period under Ruche's own delay fails" bad "$tmp/short-grace.yml"
  # The memory guard: the thresholds (set later on the settings page) need what the compose file gives.
  sed 's/^      RUCHE_MODE: jit$/      RUCHE_MODE: jit\n      RUCHE_RAM_LOW_MB: "512"\n      RUCHE_RAM_HIGH_MB: "1024"/' docker-compose.yml > "$tmp/ram.yml"
  expect "the memory thresholds are valid on top of the compose file" ok "$tmp/ram.yml"
  sed '/^      RUCHE_PROC_DIR: /d' "$tmp/ram.yml" > "$tmp/ram-no-proc.yml"
  expect "the memory thresholds need the proc directory" bad "$tmp/ram-no-proc.yml"
  sed '/^      RUCHE_WATCHDOG_INTERVAL_SECS: /d' "$tmp/ram.yml" > "$tmp/ram-no-interval.yml"
  expect "the memory thresholds need the sampling period" bad "$tmp/ram-no-interval.yml"
  rm -rf "$tmp"
  rc=$ok
  [ $rc -eq 0 ] && echo "compose check self-test: every case behaves"
  return $rc
}

if [ "${1:-}" = "--self-test" ]; then self_test; exit $?; fi
validate docker-compose.yml
validate docker-compose.yml docker-compose.local.yml
echo "compose check: ok"
