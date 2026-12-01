#!/usr/bin/env bash
# Opt-in end-to-end check of M2 against the real GitHub API (needs a read-only token and approval).
# Starts the release binary, logs in, and checks that the repository list is served fast from memory.
#   RUCHE_TEST_GITHUB_API_URL, RUCHE_TEST_GITHUB_API_VERSION  API address and version
#   RUCHE_TEST_GITHUB_TOKEN_READ_FILE                         file holding the read-only token (mode 0600)
# Only touches the process it starts. Writes nothing outside a temporary directory it removes.
set -euo pipefail
: "${RUCHE_TEST_GITHUB_API_URL:?}" "${RUCHE_TEST_GITHUB_API_VERSION:?}" "${RUCHE_TEST_GITHUB_TOKEN_READ_FILE:?}"
PAGE_MAX_MS=${CHECK_FIRST_PAGE_MAX_MS:-1000}

cargo build --release -j 2 --quiet
bin="$PWD/target/release/ruche"
work=$(mktemp -d "${TMPDIR:-.}/e2e-list.XXXXXX")
pid=""
cleanup() { [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && kill "$pid" 2>/dev/null; rm -rf "$work"; }
trap cleanup EXIT
mkdir -p "$work/runner" "$work/data"; : > "$work/runner/run.sh"
umask 077
printf 'password-for-the-e2e\n' > "$work/ui-password"

port=$((20000 + RANDOM % 40000))
RUCHE_DATA_DIR="$work/data" RUCHE_MODE=persistent RUCHE_LOG_LEVEL=info RUCHE_LOG_FILE="$work/ruche.log" \
RUCHE_SHUTDOWN_GRACE_SECS=30 RUCHE_RESTART_BACKOFF_MIN_SECS=2 RUCHE_RESTART_BACKOFF_MAX_SECS=300 \
RUCHE_RUNNER_DIR="$work/runner" RUCHE_RUNNER_ENTRYPOINT=run.sh RUCHE_SANDBOX=none \
RUCHE_BIND_ADDR="127.0.0.1:$port" RUCHE_UI_PASSWORD_FILE="$work/ui-password" \
RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60 \
RUCHE_UI_SSE_KEEPALIVE_SECS=15 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=200 \
RUCHE_GITHUB_API_URL="$RUCHE_TEST_GITHUB_API_URL" RUCHE_GITHUB_API_VERSION="$RUCHE_TEST_GITHUB_API_VERSION" \
RUCHE_GITHUB_AUTH=token RUCHE_GITHUB_TOKEN_FILE="$RUCHE_TEST_GITHUB_TOKEN_READ_FILE" RUCHE_GITHUB_HTTP_TIMEOUT_SECS=20 \
RUCHE_GITHUB_REPO_LIST_TTL_SECS=300 "$bin" run >"$work/stdout" 2>&1 &
pid=$!
base="http://127.0.0.1:$port"
for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base/health" 2>/dev/null && break; sleep 0.1; done
# The list is loaded in the background at start: wait for it like a user would.
for _ in $(seq 1 200); do grep -qE 'loaded [0-9]+ repositories|cannot load' "$work/ruche.log" && break; sleep 0.1; done
grep -E 'loaded [0-9]+ repositories|cannot load' "$work/ruche.log" || { echo "e2e: the list was not loaded" >&2; exit 1; }

cookie=$(curl -fsS -o /dev/null -D - -H "Origin: $base" --data-urlencode 'password=password-for-the-e2e' "$base/login" \
  | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
ms=$(curl -fsS -o "$work/page.html" -w '%{time_total}' -H "Cookie: $cookie" "$base/" | awk '{printf "%.1f", $1*1000}')
rows=$(grep -o '<tr><td>' "$work/page.html" | wc -l)
summary=$(grep -oE '[0-9]+ repositories, [0-9]+ where runners can be connected' "$work/page.html" || true)
echo "dashboard: ${rows} rows ('${summary}'), served in ${ms} ms (budget ${PAGE_MAX_MS} ms)"

fail=0
[ "$rows" -gt 0 ] || { echo "e2e: no repository on the page" >&2; fail=1; }
awk -v a="$ms" -v b="$PAGE_MAX_MS" 'BEGIN { exit !(a <= b) }' || { echo "e2e: page too slow" >&2; fail=1; }
token=$(tr -d '\n\r' < "$RUCHE_TEST_GITHUB_TOKEN_READ_FILE")
if grep -qF -- "$token" "$work/ruche.log" "$work/stdout" "$work/page.html"; then echo "e2e: the token leaked" >&2; fail=1; fi
kill -TERM "$pid"; code=0; wait "$pid" || code=$?; pid=""
[ "$code" -eq 0 ] || { echo "e2e: unclean stop ($code)" >&2; fail=1; }
[ $fail -eq 0 ] && echo "e2e real list: ok"
exit $fail
