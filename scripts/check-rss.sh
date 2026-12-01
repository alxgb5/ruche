#!/usr/bin/env bash
# Starts the release binary with the UI on and checks: idle memory (resident set size) under the
# budget, first page fast, clean stop on SIGTERM. Only touches the process it starts.
# Budgets (SPEC.md section 0): CHECK_RSS_MAX_MB, CHECK_FIRST_PAGE_MAX_MS, CHECK_SHUTDOWN_MAX_SECS.
set -euo pipefail
RSS_MAX_MB=${CHECK_RSS_MAX_MB:-30}
PAGE_MAX_MS=${CHECK_FIRST_PAGE_MAX_MS:-1000}
STOP_MAX_S=${CHECK_SHUTDOWN_MAX_SECS:-5}

cargo build --release -j 2 --quiet
bin="$PWD/target/release/ruche"
work=$(mktemp -d "${TMPDIR:-.}/rss-check.XXXXXX")
pid=""
cleanup() { [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && kill "$pid" 2>/dev/null; rm -rf "$work"; }
trap cleanup EXIT

mkdir -p "$work/runner" "$work/data"
: > "$work/runner/.runner"
# A stand-in for the runner: it stays up until it is stopped, like the real one.
printf '#!/bin/bash\nexec tail -f /dev/null\n' > "$work/runner/run.sh"; chmod +x "$work/runner/run.sh"
umask 077
printf 'password-for-the-check\n' > "$work/ui-password"
printf 'not-a-real-token\n' > "$work/token"

start() { # port
  RUCHE_DATA_DIR="$work/data" RUCHE_MODE=persistent RUCHE_LOG_LEVEL=info \
  RUCHE_LOG_FILE="$work/ruche.log" \
  RUCHE_SHUTDOWN_GRACE_SECS=30 RUCHE_RESTART_BACKOFF_MIN_SECS=2 RUCHE_RESTART_BACKOFF_MAX_SECS=300 \
  RUCHE_RUNNER_DIR="$work/runner" RUCHE_RUNNER_ENTRYPOINT=run.sh RUCHE_SANDBOX=none \
  RUCHE_BIND_ADDR="127.0.0.1:$1" RUCHE_UI_PASSWORD_FILE="$work/ui-password" \
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60 \
  RUCHE_UI_SSE_KEEPALIVE_SECS=15 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=200 \
  RUCHE_GITHUB_API_URL=https://api.example.test RUCHE_GITHUB_API_VERSION=2022-11-28 \
  RUCHE_GITHUB_AUTH=token RUCHE_GITHUB_TOKEN_FILE="$work/token" RUCHE_GITHUB_HTTP_TIMEOUT_SECS=20 RUCHE_GITHUB_REPO_LIST_TTL_SECS=300 \
  "$bin" run >"$work/stdout" 2>&1 &
  pid=$!
}

port=""
for _ in 1 2 3 4 5; do
  port=$((20000 + RANDOM % 40000))
  start "$port"
  for _ in $(seq 1 50); do
    if curl -fsS -o /dev/null "http://127.0.0.1:$port/health" 2>/dev/null; then break 2; fi
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.1
  done
  pid=""; port=""
done
[ -n "$port" ] || { echo "rss check: the server did not start" >&2; cat "$work/stdout" >&2; exit 1; }
base="http://127.0.0.1:$port"

# First page time (the login page), then a login and the dashboard to warm everything.
ms=$(curl -fsS -o /dev/null -w '%{time_total}' "$base/login" | awk '{printf "%.1f", $1*1000}')
cookie=$(curl -fsS -o /dev/null -D - -H "Origin: $base" --data-urlencode 'password=password-for-the-check' "$base/login" \
  | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
[ -n "$cookie" ] || { echo "rss check: login failed" >&2; exit 1; }
curl -fsS -o /dev/null -H "Cookie: $cookie" "$base/"

rss_kb=$(awk '/^VmRSS:/ {print $2}' "/proc/$pid/status")
peak_kb=$(awk '/^VmHWM:/ {print $2}' "/proc/$pid/status")
size_kb=$(( $(stat -c %s "$bin") / 1024 ))
echo "binary: ${size_kb} KiB, idle RSS: ${rss_kb} KiB (peak ${peak_kb} KiB, budget ${RSS_MAX_MB} MB), first page: ${ms} ms (budget ${PAGE_MAX_MS} ms)"

# Clean stop: SIGTERM to the process started here, exit code 0 within the limit.
start_s=$(date +%s)
kill -TERM "$pid"
code=0
for _ in $(seq 1 $((STOP_MAX_S * 10))); do
  kill -0 "$pid" 2>/dev/null || break
  sleep 0.1
done
if kill -0 "$pid" 2>/dev/null; then echo "rss check: did not stop within ${STOP_MAX_S}s" >&2; exit 1; fi
wait "$pid" || code=$?
pid=""
echo "stop: exit code ${code} after $(( $(date +%s) - start_s )) s"

fail=0
[ "$rss_kb" -le $((RSS_MAX_MB * 1024)) ] || { echo "rss check: memory over budget" >&2; fail=1; }
awk -v a="$ms" -v b="$PAGE_MAX_MS" 'BEGIN { exit !(a <= b) }' || { echo "rss check: first page too slow" >&2; fail=1; }
[ "$code" -eq 0 ] || { echo "rss check: unclean exit" >&2; fail=1; }
grep -q 'stopped' "$work/ruche.log" || { echo "rss check: no clean stop line in the log" >&2; fail=1; }
# No secret in the log or the output.
if grep -qE 'password-for-the-check|not-a-real-token' "$work/ruche.log" "$work/stdout"; then
  echo "rss check: a secret reached the logs" >&2; fail=1
fi
[ $fail -eq 0 ] && echo "rss check: ok"
exit $fail
