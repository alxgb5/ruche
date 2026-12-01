#!/usr/bin/env bash
# Starts the release binary a few times and checks, on the real program, what the unit tests check
# in parts: one instance per data directory (a second start leaves quietly), reload on SIGHUP (a
# valid change is applied, an invalid one is refused and the program keeps serving), and the
# start-up sandbox self-test (a sandbox that cannot run the runner stops Ruche with the reason).
# Only touches the processes it starts.
set -euo pipefail
cargo build --release -j 2 --quiet
bin="$PWD/target/release/ruche"
work=$(mktemp -d "${TMPDIR:-.}/supervision-check.XXXXXX")
pid=""
cleanup() { [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && kill "$pid" 2>/dev/null; rm -rf "$work"; }
trap cleanup EXIT
fail=0
bad() { echo "supervision check: $*" >&2; fail=1; }

mkdir -p "$work/runner/bin" "$work/data" "$work/data2"
: > "$work/runner/bin/runner"; chmod +x "$work/runner/bin/runner"
: > "$work/runner/.runner"
umask 077
printf 'password-for-the-check\n' > "$work/ui-password"
printf 'not-a-real-token\n' > "$work/token"
printf 'RUCHE_LOG_LEVEL=info\nRUCHE_IDLE_RUNNERS=0\n' > "$work/ruche.env"
port=$((20000 + RANDOM % 40000))

common=(
  RUCHE_SHUTDOWN_GRACE_SECS=5 RUCHE_RESTART_BACKOFF_MIN_SECS=1 RUCHE_RESTART_BACKOFF_MAX_SECS=5
  RUCHE_RUNNER_DIR="$work/runner" RUCHE_RUNNER_ENTRYPOINT=bin/runner
  RUCHE_GITHUB_API_URL=https://api.example.test RUCHE_GITHUB_API_VERSION=2022-11-28
  RUCHE_GITHUB_AUTH=token RUCHE_GITHUB_TOKEN_FILE="$work/token" RUCHE_GITHUB_HTTP_TIMEOUT_SECS=5 RUCHE_GITHUB_REPO_LIST_TTL_SECS=300
)
ui=(
  RUCHE_BIND_ADDR="127.0.0.1:$port" RUCHE_UI_PASSWORD_FILE="$work/ui-password"
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60
  RUCHE_UI_SSE_KEEPALIVE_SECS=1 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=50
)

# 1. One instance per data directory.
env "${common[@]}" "${ui[@]}" RUCHE_MODE=jit RUCHE_SANDBOX=none RUCHE_DATA_DIR="$work/data" \
  RUCHE_RUNNER_NAME_PREFIX=check- RUCHE_RUNNER_LABELS=self-hosted RUCHE_GITHUB_RUNNER_GROUP_ID=1 \
  RUCHE_POLL_INTERVAL_SECS=5 RUCHE_MAX_CONCURRENT_JOBS=1 RUCHE_ENV_FILE="$work/ruche.env" RUCHE_LOG_FILE="$work/ruche.log" "$bin" run >"$work/out1" 2>&1 &
pid=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "http://127.0.0.1:$port/health" 2>/dev/null && break; sleep 0.1; done
curl -fsS -o /dev/null "http://127.0.0.1:$port/health" || { bad "the first instance did not start"; cat "$work/out1" >&2; exit 1; }

code=0
env "${common[@]}" RUCHE_MODE=persistent RUCHE_SANDBOX=none RUCHE_DATA_DIR="$work/data" RUCHE_LOG_LEVEL=info \
  RUCHE_BIND_ADDR="127.0.0.1:$((port + 1))" RUCHE_UI_PASSWORD_FILE="$work/ui-password" \
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60 \
  RUCHE_UI_SSE_KEEPALIVE_SECS=15 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=50 \
  timeout 10 "$bin" run >"$work/out2" 2>"$work/err2" || code=$?
[ "$code" -eq 0 ] && echo "1. a second instance on the same data directory leaves with exit code 0" || bad "1. second instance exit code $code"
[ ! -s "$work/err2" ] && echo "1. ... and says nothing on its error output (safe in a cron line)" || bad "1. second instance wrote on stderr: $(head -c 200 "$work/err2")"
curl -fsS -o /dev/null "http://127.0.0.1:$port/health" && echo "1. the first instance is untouched" || bad "1. the first instance died"

# 2. Reload: what is applied really is, what is not is said, and /config shows what is in force.
base="http://127.0.0.1:$port"
cookie=$(curl -fsS -o /dev/null -D - -H "Origin: $base" --data-urlencode 'password=password-for-the-check' "$base/login" \
  | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
shown() { curl -fsS -H "Cookie: $cookie" "$base/config"; }
shown | grep -q 'RUCHE_IDLE_RUNNERS=0' && shown | grep -q 'RUCHE_LOG_LEVEL=info' || bad "2. /config does not show the starting values"
# The idle count can change live; the log level and the GitHub token cannot.
printf 'RUCHE_LOG_LEVEL=debug\nRUCHE_IDLE_RUNNERS=2\n' > "$work/ruche.env"
kill -HUP "$pid"
for _ in $(seq 1 50); do grep -q 'configuration reloaded' "$work/ruche.log" && break; sleep 0.1; done
grep -q 'configuration reloaded' "$work/ruche.log" && echo "2. SIGHUP with a valid change: reloaded" || bad "2. no reload line after SIGHUP"
page=$(shown)
echo "$page" | grep -q 'RUCHE_IDLE_RUNNERS=2' && echo "2. a live setting is applied and shown (idle runners 0 -> 2)" || bad "2. the idle count was not applied"
echo "$page" | grep -q 'RUCHE_LOG_LEVEL=info' && echo "2. a setting that needs a restart is NOT applied: /config still shows the level in force" || bad "2. /config shows a level that is not in force"
grep -q 'RUCHE_LOG_LEVEL changed in the configuration, it needs a restart' "$work/ruche.log" \
  && echo "2. ... and the log says it needs a restart" || bad "2. no restart warning in the log"
printf 'RUCHE_LOG_LEVEL=not-a-level-at-all\nRUCHE_IDLE_RUNNERS=2\n' > "$work/ruche.env"
kill -HUP "$pid"
for _ in $(seq 1 50); do grep -q 'reload refused' "$work/ruche.log" && break; sleep 0.1; done
grep -q 'reload refused' "$work/ruche.log" && echo "2. SIGHUP with an invalid change: refused, the running configuration is kept" || bad "2. no refusal line"
grep -q 'not-a-level-at-all' "$work/ruche.log" "$work/out1" && bad "2. the invalid value was echoed"
curl -fsS -o /dev/null "http://127.0.0.1:$port/health" && echo "2. still serving after the refused reload" || bad "2. the program died on a bad reload"

# 2b. Live updates: the scripts are served by the binary, the event stream is open, and an open
# stream does not keep Ruche from stopping.
code_js=$(curl -sS -o "$work/htmx.js" -w '%{http_code}' -H "Cookie: $cookie" "$base/static/htmx.min.js")
[ "$code_js" = 200 ] && head -c 9 "$work/htmx.js" | grep -q 'var htmx=' && echo "2. the vendored script is served by the binary" || bad "2. htmx not served ($code_js)"
curl -sS -N -D "$work/sse.head" -H "Cookie: $cookie" "$base/events" > "$work/sse.body" 2>/dev/null &
sse=$!
for _ in $(seq 1 50); do grep -q 'keepalive\|event:' "$work/sse.body" 2>/dev/null && break; sleep 0.2; done
grep -qi '^content-type: text/event-stream' "$work/sse.head" && grep -q 'keepalive' "$work/sse.body" \
  && echo "2. the event stream is open and sends its heartbeat" || bad "2. no event stream: $(head -c 200 "$work/sse.head")"
curl -sS -o /dev/null -w '%{http_code}' "$base/events" | grep -q 401 && echo "2. the stream needs a session" || bad "2. /events without session"
t0=$(date +%s)
kill -TERM "$pid"; c=0; wait "$pid" || c=$?; pid=""
dt=$(( $(date +%s) - t0 ))
kill "$sse" 2>/dev/null || true; wait "$sse" 2>/dev/null || true
[ "$c" -eq 0 ] && echo "   stop: exit code 0 after ${dt} s with a stream open" || bad "unclean stop ($c)"
[ "$dt" -le 5 ] || bad "2. the stop took ${dt} s with a stream open"

# 3. Start-up sandbox self-test: a sandbox program that refuses to run makes Ruche stop.
cat > "$work/fake-bwrap" <<'FAKE'
#!/bin/sh
echo "bwrap: No permissions to create a new namespace" >&2
exit 1
FAKE
chmod +x "$work/fake-bwrap"
code=0
env "${common[@]}" RUCHE_MODE=jit RUCHE_SANDBOX=bwrap RUCHE_BWRAP_PATH="$work/fake-bwrap" RUCHE_SANDBOX_NET=host \
  RUCHE_SANDBOX_RO_BINDS="$work/runner" RUCHE_SANDBOX_PATH=/nowhere RUCHE_RUNNER_CHECK_ARGS=--version \
  RUCHE_RUNNER_NAME_PREFIX=check- RUCHE_RUNNER_LABELS=self-hosted RUCHE_GITHUB_RUNNER_GROUP_ID=1 \
  RUCHE_POLL_INTERVAL_SECS=5 RUCHE_IDLE_RUNNERS=0 RUCHE_MAX_CONCURRENT_JOBS=1 RUCHE_LOG_LEVEL=info \
  RUCHE_DATA_DIR="$work/data2" timeout 20 "$bin" run >"$work/out3" 2>"$work/err3" || code=$?
[ "$code" -eq 1 ] && echo "3. a sandbox that cannot start: Ruche refuses to start (exit code 1)" || bad "3. exit code $code instead of 1"
grep -q 'sandbox self-test failed' "$work/err3" && grep -q 'No permissions to create a new namespace' "$work/err3" \
  && echo "3. ... and says why" || bad "3. the reason is missing: $(head -c 300 "$work/err3")"
[ -z "$(ls -A "$work/data2/selftest" 2>/dev/null)" ] && echo "3. ... without leaving its throwaway directory" || bad "3. throwaway directory left"

# 4. A read-only bind must not expose the token file or the data directory (a parent folder would).
code=0
env "${common[@]}" RUCHE_MODE=jit RUCHE_SANDBOX=bwrap RUCHE_BWRAP_PATH="$work/fake-bwrap" RUCHE_SANDBOX_NET=host \
  RUCHE_SANDBOX_RO_BINDS="$work" RUCHE_SANDBOX_PATH=/nowhere RUCHE_RUNNER_CHECK_ARGS=--version \
  RUCHE_RUNNER_NAME_PREFIX=check- RUCHE_RUNNER_LABELS=self-hosted RUCHE_GITHUB_RUNNER_GROUP_ID=1 \
  RUCHE_POLL_INTERVAL_SECS=5 RUCHE_IDLE_RUNNERS=0 RUCHE_MAX_CONCURRENT_JOBS=1 RUCHE_LOG_LEVEL=info \
  RUCHE_DATA_DIR="$work/data2" "$bin" check-config >"$work/out4" 2>"$work/err4" || code=$?
[ "$code" -eq 2 ] && echo "4. a read-only bind of a parent folder of the secrets is refused (exit code 2)" || bad "4. exit code $code instead of 2"
grep -q 'RUCHE_SANDBOX_RO_BINDS: an entry overlaps RUCHE_GITHUB_TOKEN_FILE' "$work/err4" && grep -q 'overlaps RUCHE_DATA_DIR' "$work/err4" \
  && echo "4. ... and names the protected variables" || bad "4. the message does not name them: $(head -c 400 "$work/err4")"
grep -q 'not-a-real-token' "$work/err4" "$work/out4" && bad "4. the token value was printed"

# 5. GitHub connection from the UI (app mode): no token variable, the encrypted store and its key.
key=$("$bin" generate-key 2>/dev/null)
[ "${#key}" -eq 64 ] && printf '%s' "$key" | grep -qE '^[0-9a-f]{64}$' && echo "5. generate-key prints 64 hexadecimal digits" || bad "5. generate-key: '$key'"
port5=$((20000 + RANDOM % 40000))
mkdir -p "$work/data5"
app_env=(
  RUCHE_MODE=persistent RUCHE_SANDBOX=none RUCHE_DATA_DIR="$work/data5" RUCHE_LOG_LEVEL=info RUCHE_LOG_FILE="$work/ruche5.log"
  RUCHE_SHUTDOWN_GRACE_SECS=5 RUCHE_RESTART_BACKOFF_MIN_SECS=1 RUCHE_RESTART_BACKOFF_MAX_SECS=5
  RUCHE_RUNNER_DIR="$work/runner" RUCHE_RUNNER_ENTRYPOINT=bin/runner
  RUCHE_GITHUB_AUTH=app RUCHE_PUBLIC_URL="http://127.0.0.1:$port5" RUCHE_GITHUB_WEB_URL=https://github.example.test
  RUCHE_GITHUB_API_URL=https://api.example.test RUCHE_GITHUB_API_VERSION=2022-11-28
  RUCHE_GITHUB_HTTP_TIMEOUT_SECS=5 RUCHE_GITHUB_REPO_LIST_TTL_SECS=300
  RUCHE_BIND_ADDR="127.0.0.1:$port5" RUCHE_UI_PASSWORD_FILE="$work/ui-password"
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60
  RUCHE_UI_SSE_KEEPALIVE_SECS=1 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=50
)
env "${app_env[@]}" "$bin" run >"$work/out5" 2>&1 &
pid=$!
base5="http://127.0.0.1:$port5"
for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base5/health" 2>/dev/null && break; sleep 0.1; done
curl -fsS -o /dev/null "$base5/health" && echo "5. app mode starts without any token variable" || { bad "5. app mode did not start: $(head -c 300 "$work/out5")"; }
mode=$(stat -c '%a' "$work/data5/vault.key" 2>/dev/null || echo none)
[ "$mode" = 600 ] && echo "5. the store key was created next to the data with mode 600" || bad "5. store key mode: $mode"
grep -q 'created the key of the encrypted store' "$work/ruche5.log" && echo "5. ... and the log says where it protects and where it does not" || bad "5. no key warning in the log"
cookie5=$(curl -fsS -o /dev/null -D - -H "Origin: $base5" --data-urlencode 'password=password-for-the-check' "$base5/login" \
  | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
page5=$(curl -fsS -H "Cookie: $cookie5" "$base5/")
echo "$page5" | grep -q 'Create my GitHub App' && echo "5. the dashboard offers to create the GitHub App" || bad "5. no App creation form"
csrf5=$(echo "$page5" | grep -o 'name="csrf" value="[0-9a-f]*"' | head -1 | sed 's/.*value="//; s/"//')
curl -sS -D "$work/h5" -o "$work/p5" -H "Origin: $base5" -H "Cookie: $cookie5" --data-urlencode "csrf=$csrf5" --data-urlencode "name=Check App" --data-urlencode "org=" "$base5/github/app/new"
grep -qi "^content-security-policy:.*form-action 'self' https://github.example.test" "$work/h5" && grep -q 'name="manifest"' "$work/p5" \
  && echo "5. the manifest page may post to GitHub's address only" || bad "5. manifest page: $(head -c 300 "$work/h5")"
code5=$(curl -sS -o /dev/null -w '%{http_code}' "$base5/github/app/callback?code=abc&state=forged")
[ "$code5" = 400 ] && echo "5. a return with a forged state is refused (400), no cookie needed" || bad "5. forged return answered $code5"
grep -q 'password-for-the-check' "$work/ruche5.log" && bad "5. the password is in the log"
kill -TERM "$pid"; c=0; wait "$pid" || c=$?; pid=""
[ "$c" -eq 0 ] && echo "5. stop: exit code 0" || bad "5. unclean stop ($c)"
# A key file that others can read is refused with the reason, and the data is untouched.
chmod 644 "$work/data5/vault.key"
code=0
env "${app_env[@]}" timeout 10 "$bin" run >"$work/out5b" 2>&1 || code=$?
[ "$code" -ne 0 ] && grep -q 'must not be readable by others' "$work/out5b" && echo "5. a key file readable by others stops Ruche with the reason" || bad "5. loose key mode: exit $code, $(head -c 200 "$work/out5b")"

# 6. First setup: no password anywhere, a one-time code on the console, then the password is stored hashed.
port6=$((20000 + RANDOM % 40000))
mkdir -p "$work/data6"
setup_env=(
  RUCHE_MODE=persistent RUCHE_SANDBOX=none RUCHE_DATA_DIR="$work/data6" RUCHE_LOG_LEVEL=info RUCHE_LOG_FILE="$work/ruche6.log"
  RUCHE_SHUTDOWN_GRACE_SECS=5 RUCHE_RESTART_BACKOFF_MIN_SECS=1 RUCHE_RESTART_BACKOFF_MAX_SECS=5
  RUCHE_RUNNER_DIR="$work/runner" RUCHE_RUNNER_ENTRYPOINT=bin/runner
  RUCHE_GITHUB_AUTH=token RUCHE_GITHUB_API_URL=https://api.example.test RUCHE_GITHUB_API_VERSION=2022-11-28
  RUCHE_GITHUB_HTTP_TIMEOUT_SECS=5 RUCHE_GITHUB_REPO_LIST_TTL_SECS=300
  RUCHE_BIND_ADDR="127.0.0.1:$port6" RUCHE_PASSWORD_HASH_ITERATIONS=1000 RUCHE_UI_PASSWORD_MIN_CHARS=8
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=5
  RUCHE_UI_SSE_KEEPALIVE_SECS=1 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=50
)
base6="http://127.0.0.1:$port6"
env "${setup_env[@]}" "$bin" run >"$work/out6" 2>&1 &
pid=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base6/health" 2>/dev/null && break; sleep 0.1; done
code6=$(grep -o 'setup code: [A-Z0-9-]*' "$work/out6" | head -1 | awk '{print $3}')
[ -n "$code6" ] && echo "6. with no password, the setup code is on the console" || bad "6. no setup code: $(head -c 300 "$work/out6")"
grep -q "$code6" "$work/ruche6.log" && bad "6. the setup code is in the log file"
loc=$(curl -sS -o /dev/null -w '%{redirect_url}' "$base6/")
case "$loc" in */setup) echo "6. every page redirects to /setup until the password exists";; *) bad "6. redirect: '$loc'";; esac
c=$(curl -sS -o /dev/null -w '%{http_code}' -H "Origin: $base6" --data-urlencode 'code=WRONG-CODE' --data-urlencode 'password=a long enough pw' --data-urlencode 'again=a long enough pw' "$base6/setup")
[ "$c" = 401 ] && echo "6. a wrong code is refused (401)" || bad "6. wrong code answered $c"
sleep 1.3  # the source waits a little after a failure
cookie6=$(curl -sS -o /dev/null -D - -H "Origin: $base6" --data-urlencode "code=$code6" --data-urlencode 'password=a long enough pw' --data-urlencode 'again=a long enough pw' "$base6/setup" \
  | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
sleep 0.2
[ -n "$cookie6" ] && echo "6. the right code sets the password and signs in" || bad "6. setup refused"
curl -fsS -H "Cookie: $cookie6" "$base6/" | grep -q 'Sign out' && echo "6. the dashboard is served after the setup" || bad "6. dashboard not served"
[ "$(stat -c '%a' "$work/data6/vault.bin" 2>/dev/null)" = 600 ] && echo "6. the store holds the password, mode 600" || bad "6. no store file"
grep -rqF 'a long enough pw' "$work/data6" "$work/ruche6.log" "$work/out6" && bad "6. the password is in clear somewhere"
kill -TERM "$pid"; wait "$pid" || true; pid=""
env "${setup_env[@]}" "$bin" run >"$work/out6b" 2>&1 &
pid=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base6/health" 2>/dev/null && break; sleep 0.1; done
grep -q 'FIRST SETUP' "$work/out6b" && bad "6. a setup code after the password exists" || echo "6. after a restart there is no setup code"
c1=$(curl -sS -o /dev/null -w '%{http_code}' -H "Origin: $base6" --data-urlencode 'password=a long enough pw' "$base6/login")
[ "$c1" = 303 ] && echo "6. the stored password works at the login after a restart" || bad "6. login answered $c1"
kill -TERM "$pid"; wait "$pid" || true; pid=""

[ $fail -eq 0 ] && echo "supervision check: ok"
exit $fail
