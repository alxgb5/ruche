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
srv=""
cleanup() {
  { [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && kill "$pid" 2>/dev/null; } || true
  { [ -n "$srv" ] && kill "$srv" 2>/dev/null; } || true
  rm -rf "$work"
}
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
# Just-in-time mode with nothing connected: the dashboard walks through the first steps.
home=$(curl -fsS -H "Cookie: $cookie" "$base/")
{ echo "$home" | grep -q 'id="getting-started"' && echo "$home" | grep -q 'Set your password' && echo "$home" | grep -q 'class="current"'; } \
  && echo "2. the dashboard of a new just-in-time installation lists the first steps" || bad "2. no Getting started list on the dashboard"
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

# 3b. The same failure with a web page: Ruche keeps serving it, the runners off and the reason on the page.
port3=$((20000 + RANDOM % 40000)); base3="http://127.0.0.1:$port3"
env "${common[@]}" RUCHE_MODE=jit RUCHE_SANDBOX=bwrap RUCHE_BWRAP_PATH="$work/fake-bwrap" RUCHE_SANDBOX_NET=host \
  RUCHE_SANDBOX_RO_BINDS="$work/runner" RUCHE_SANDBOX_PATH=/nowhere RUCHE_RUNNER_CHECK_ARGS=--version \
  RUCHE_RUNNER_NAME_PREFIX=check- RUCHE_RUNNER_LABELS=self-hosted RUCHE_GITHUB_RUNNER_GROUP_ID=1 \
  RUCHE_POLL_INTERVAL_SECS=5 RUCHE_IDLE_RUNNERS=0 RUCHE_MAX_CONCURRENT_JOBS=1 RUCHE_LOG_LEVEL=info \
  RUCHE_DATA_DIR="$work/data3b" RUCHE_BIND_ADDR="127.0.0.1:$port3" RUCHE_UI_PASSWORD_FILE="$work/ui-password" \
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60 \
  RUCHE_UI_SSE_KEEPALIVE_SECS=1 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=50 \
  "$bin" run >"$work/out3b" 2>&1 &
pid=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base3/health" 2>/dev/null && break; sleep 0.1; done
if curl -fsS -o /dev/null "$base3/health" 2>/dev/null; then
  cookie3=$(curl -fsS -o /dev/null -D - -H "Origin: $base3" --data-urlencode 'password=password-for-the-check' "$base3/login" \
    | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
  home3=$(curl -fsS -H "Cookie: $cookie3" "$base3/")
  { echo "$home3" | grep -q 'Runners are off' && echo "$home3" | grep -q 'No permissions to create a new namespace'; } \
    && echo "3. a sandbox that cannot start, with a web page: Ruche keeps running and the page says why" || bad "3. no reason on the page"
else
  bad "3. with a web page Ruche did not keep running: $(head -c 300 "$work/out3b")"
fi
kill -TERM "$pid" 2>/dev/null; c=0; wait "$pid" 2>/dev/null || c=$?; pid=""
[ "$c" -eq 0 ] && echo "3. ... and it stops cleanly (exit code 0)" || bad "3. unclean stop ($c)"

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

# 7. First runner: an empty runner directory, the updater on, a release server of its own. Ruche
#    installs the runner (hash from the release notes) before anything else and then runs; a wrong
#    hash stops it with the reason and leaves the directory empty.
port7=$((20000 + RANDOM % 40000)); rel_port=$((port7 + 1))
rel="$work/release"; mkdir -p "$rel/pkg/bin" "$work/fresh-runner" "$work/data7"
printf '#!/bin/sh\necho "2.9.9"\n' > "$rel/pkg/bin/runner"; chmod 755 "$rel/pkg/bin/runner"
tar -czf "$rel/runner-linux-x64-2.9.9.tar.gz" -C "$rel/pkg" bin
good_hash=$(sha256sum "$rel/runner-linux-x64-2.9.9.tar.gz" | cut -d' ' -f1)
cat > "$work/release-server.py" <<PY
import http.server, json, os, sys
root, port, hash_file = sys.argv[1], int(sys.argv[2]), sys.argv[3]
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        asset = "runner-linux-x64-2.9.9.tar.gz"
        if self.path == "/release":
            body = json.dumps({"tag_name": "v2.9.9", "draft": False, "prerelease": False,
              "body": "- %s <!-- BEGIN SHA x -->%s<!-- END SHA x -->" % (asset, open(hash_file).read().strip()),
              "assets": [{"name": asset, "browser_download_url": "http://127.0.0.1:%d/download/%s" % (port, asset),
                          "size": os.path.getsize(os.path.join(root, asset))}]}).encode()
            self.send_response(200); self.send_header("Content-Type", "application/json")
        elif self.path == "/download/" + asset:
            body = open(os.path.join(root, asset), "rb").read()
            self.send_response(200); self.send_header("Content-Type", "application/gzip")
        else:
            body = b"{}"; self.send_response(404)
        self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
PY
printf '%s\n' "$good_hash" > "$work/hash"
python3 -I "$work/release-server.py" "$rel" "$rel_port" "$work/hash" &
srv=$!
for _ in $(seq 1 50); do curl -fsS -o /dev/null "http://127.0.0.1:$rel_port/release" 2>/dev/null && break; sleep 0.1; done
first_env=(
  RUCHE_MODE=jit RUCHE_SANDBOX=none RUCHE_DATA_DIR="$work/data7" RUCHE_LOG_LEVEL=info RUCHE_LOG_FILE="$work/ruche7.log"
  RUCHE_SHUTDOWN_GRACE_SECS=5 RUCHE_RESTART_BACKOFF_MIN_SECS=1 RUCHE_RESTART_BACKOFF_MAX_SECS=5
  RUCHE_RUNNER_DIR="$work/fresh-runner" RUCHE_RUNNER_ENTRYPOINT=bin/runner RUCHE_RUNNER_CHECK_ARGS=--version
  RUCHE_RUNNER_NAME_PREFIX=check- RUCHE_RUNNER_LABELS=self-hosted RUCHE_RUNNER_AUTO_UPDATE=true
  RUCHE_RUNNER_RELEASES_API_URL="http://127.0.0.1:$rel_port/release" RUCHE_RUNNER_ASSET_PATTERN='runner-linux-x64-{version}.tar.gz'
  RUCHE_RUNNER_UPDATE_INTERVAL_SECS=3600 RUCHE_RUNNER_UPDATE_MAX_DOWNLOAD_MB=10 RUCHE_RUNNER_UPDATE_MAX_UNPACKED_MB=10 RUCHE_RUNNER_UPDATE_TIMEOUT_SECS=20
  RUCHE_GITHUB_AUTH=token RUCHE_GITHUB_TOKEN_FILE="$work/token" RUCHE_GITHUB_API_URL=https://api.example.test RUCHE_GITHUB_API_VERSION=2022-11-28
  RUCHE_GITHUB_HTTP_TIMEOUT_SECS=5 RUCHE_GITHUB_REPO_LIST_TTL_SECS=300 RUCHE_GITHUB_RUNNER_GROUP_ID=1
  RUCHE_POLL_INTERVAL_SECS=5 RUCHE_IDLE_RUNNERS=0 RUCHE_MAX_CONCURRENT_JOBS=1
  RUCHE_BIND_ADDR="127.0.0.1:$port7" RUCHE_UI_PASSWORD_FILE="$work/ui-password"
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60
  RUCHE_UI_SSE_KEEPALIVE_SECS=1 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=50
)
# 7a. A wrong hash installs nothing and says why. Without a web page Ruche stops with the reason; with
#     one it keeps serving it, with the runners off and the reason on the page (a container that exits
#     restarts in a loop and shows nobody anything).
printf '%s\n' "0000000000000000000000000000000000000000000000000000000000000000" > "$work/hash"
noui7=()
for kv in "${first_env[@]}"; do
  case "$kv" in RUCHE_BIND_ADDR=*|RUCHE_UI_*|RUCHE_LOG_BUFFER_LINES=*) ;; *) noui7+=("$kv") ;; esac
done
code=0
env "${noui7[@]}" timeout 20 "$bin" run >"$work/out7a" 2>&1 || code=$?
{ [ "$code" -ne 0 ] && grep -q 'the first install failed' "$work/out7a" && grep -q 'SHA-256' "$work/out7a"; } \
  && echo "7. a wrong hash, without a web page: Ruche stops with the reason" || bad "7. wrong hash: exit $code, $(head -c 300 "$work/out7a")"
env "${first_env[@]}" "$bin" run >"$work/out7a2" 2>&1 &
pid=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "http://127.0.0.1:$port7/health" 2>/dev/null && break; sleep 0.1; done
if curl -fsS -o /dev/null "http://127.0.0.1:$port7/health" 2>/dev/null; then
  echo "7. a wrong hash, with a web page: Ruche keeps running (no crash loop)"
  base7="http://127.0.0.1:$port7"
  cookie7=$(curl -fsS -o /dev/null -D - -H "Origin: $base7" --data-urlencode 'password=password-for-the-check' "$base7/login" \
    | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
  home7=$(curl -fsS -H "Cookie: $cookie7" "$base7/")
  { echo "$home7" | grep -q 'Runners are off' && echo "$home7" | grep -q 'SHA-256'; } \
    && echo "7. ... and the dashboard says that the runners are off, and why" || bad "7. no 'Runners are off' box with the reason on the dashboard"
  curl -fsS -H "Cookie: $cookie7" "$base7/api/v1/status" | grep -q '"runtime_problem":"' \
    && echo "7. ... and the status carries the reason" || bad "7. the status does not carry the reason"
else
  bad "7. a wrong hash with a web page: Ruche did not keep serving: $(head -c 300 "$work/out7a2")"
fi
kill -TERM "$pid" 2>/dev/null; wait "$pid" 2>/dev/null || true; pid=""
[ -z "$(ls -A "$work/fresh-runner")" ] && echo "7. ... the runner directory is still empty" || bad "7. the runner directory is not empty after a refused install"
# 7b. The right hash: the runner is installed, then Ruche runs.
printf '%s\n' "$good_hash" > "$work/hash"
env "${first_env[@]}" "$bin" run >"$work/out7b" 2>&1 &
pid=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "http://127.0.0.1:$port7/health" 2>/dev/null && break; sleep 0.1; done
curl -fsS -o /dev/null "http://127.0.0.1:$port7/health" && echo "7. with the right hash Ruche installs the runner and starts" || { bad "7. did not start: $(head -c 400 "$work/out7b")"; }
[ "$("$work/fresh-runner/bin/runner" --version 2>/dev/null)" = "2.9.9" ] && echo "7. the installed runner runs and reports 2.9.9" || bad "7. no working runner installed"
grep -q 'runner 2.9.9 installed' "$work/ruche7.log" && echo "7. the log says which version was installed" || bad "7. nothing in the log about the install"
if ls -A "$work" | grep -q '^\.fresh-runner'; then bad "7. staging left behind"; else echo "7. no staging directory is left"; fi
kill -TERM "$pid"; wait "$pid" || true; pid=""
# 7c. A second start finds the runner there and installs nothing.
installs_before=$(grep -c 'installing the official runner' "$work/ruche7.log")
env "${first_env[@]}" "$bin" run >"$work/out7c" 2>&1 &
pid=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "http://127.0.0.1:$port7/health" 2>/dev/null && break; sleep 0.1; done
[ "$(grep -c 'installing the official runner' "$work/ruche7.log")" -eq "$installs_before" ] \
  && echo "7. a second start installs nothing" || bad "7. the runner was installed again"
kill -TERM "$pid"; wait "$pid" || true; pid=""
kill "$srv" 2>/dev/null || true; wait "$srv" 2>/dev/null || true

# 8. Runner settings saved from the web page: written with mode 600, refused when invalid or when the
#    environment sets them, and read again by the next start.
port8=$((20000 + RANDOM % 40000)); base8="http://127.0.0.1:$port8"
mkdir -p "$work/data8"
env8=(
  "${common[@]}" RUCHE_MODE=persistent RUCHE_SANDBOX=none RUCHE_DATA_DIR="$work/data8" RUCHE_LOG_LEVEL=info
  RUCHE_BIND_ADDR="127.0.0.1:$port8" RUCHE_UI_PASSWORD_FILE="$work/ui-password"
  RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60
  RUCHE_UI_SSE_KEEPALIVE_SECS=1 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=50 RUCHE_LOG_FILE="$work/ruche8.log"
)
start8() {
  env "${env8[@]}" "$bin" run >>"$work/out8" 2>&1 &
  pid=$!
  for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base8/health" 2>/dev/null && break; sleep 0.1; done
  cookie8=$(curl -fsS -o /dev/null -D - -H "Origin: $base8" --data-urlencode 'password=password-for-the-check' "$base8/login" \
    | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
  csrf8=$(curl -fsS -H "Cookie: $cookie8" "$base8/settings" | grep -o 'name="csrf" value="[0-9a-f]*"' | head -1 | sed 's/.*value="//; s/"//')
}
post8() { curl -sS -o "$work/post8" -w '%{http_code}' -H "Origin: $base8" -H "Cookie: $cookie8" --data-urlencode "csrf=$csrf8" "$@" "$base8/settings/runtime"; }
start8
page8=$(curl -fsS -H "Cookie: $cookie8" "$base8/settings")
echo "$page8" | grep -q 'name="RUCHE_JOB_MAX_SECS"' && echo "8. the settings page lists the runner settings" || bad "8. no runner settings on the page"
echo "$page8" | grep -qE 'name="RUCHE_(BIND_ADDR|SANDBOX_RW_BINDS|RUNNER_DIR|GITHUB_API_URL|GITHUB_TOKEN)"' && bad "8. the page offers something outside the closed list" \
  || echo "8. ... and nothing outside the closed list (no path, address, secret or sandbox setting)"
c=$(post8 --data-urlencode 'RUCHE_JOB_MAX_SECS=900')
[ "$c" = 200 ] && grep -q 'Saved' "$work/post8" && echo "8. a valid value is saved" || bad "8. save answered $c: $(head -c 200 "$work/post8")"
[ "$(stat -c '%a' "$work/data8/settings.json" 2>/dev/null)" = 600 ] && echo "8. settings.json is written with mode 600" || bad "8. settings.json missing or not 600"
grep -q 'RUCHE_JOB_MAX_SECS=900' <(curl -fsS -H "Cookie: $cookie8" "$base8/config") && echo "8. /config shows the new value" || bad "8. /config does not show it"
c=$(post8 --data-urlencode 'RUCHE_JOB_MAX_SECS=soon')
{ [ "$c" = 422 ] && grep -q 'RUCHE_JOB_MAX_SECS' "$work/post8" && ! grep -q 'soon' "$work/post8"; } \
  && echo "8. an invalid value is refused (422), the variable named, the value not echoed" || bad "8. invalid value answered $c"
grep -q '"900"' "$work/data8/settings.json" && echo "8. ... and the saved value is untouched" || bad "8. the refused value changed the file"
c=$(post8 --data-urlencode 'RUCHE_LOG_LEVEL=debug')
{ [ "$c" = 422 ] && grep -q 'set by the environment' "$work/post8"; } && echo "8. a variable the environment sets cannot be changed from the page" || bad "8. env-set variable answered $c"
c=$(post8 --data-urlencode 'RUCHE_BIND_ADDR=0.0.0.0:80' --data-urlencode 'RUCHE_SANDBOX_RW_BINDS=/' --data-urlencode 'RUCHE_JOB_MAX_SECS=900')
! grep -q 'BIND_ADDR\|RW_BINDS' "$work/data8/settings.json" && echo "8. a forged post for a variable outside the list saves nothing of it" || bad "8. something outside the list was saved"
kill -TERM "$pid"; wait "$pid" || true; pid=""
start8
grep -q 'RUCHE_JOB_MAX_SECS=900' <(curl -fsS -H "Cookie: $cookie8" "$base8/config") && echo "8. a restart reads the saved value" || bad "8. the saved value was not read at start"
kill -TERM "$pid"; wait "$pid" || true; pid=""
# A hand-edited file naming something outside the list stops Ruche with the reason.
printf '{"values":{"RUCHE_SANDBOX_RW_BINDS":"/"}}' > "$work/data8/settings.json"
code=0
env "${env8[@]}" timeout 10 "$bin" run >"$work/out8b" 2>&1 || code=$?
{ [ "$code" -ne 0 ] && grep -q 'settings.json' "$work/out8b"; } && echo "8. a settings file naming a variable outside the list stops Ruche with the reason" || bad "8. bad file: exit $code, $(head -c 200 "$work/out8b")"

[ $fail -eq 0 ] && echo "supervision check: ok"
exit $fail
