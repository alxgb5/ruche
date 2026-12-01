#!/usr/bin/env bash
# Opt-in end-to-end check of M3 against the real GitHub API and a throwaway repository.
# Needs the maintainer's approval and a token limited to that repository (Administration: read and
# write, Actions: read). Starts the release binary, then, through the web UI like a user would:
#   A. Connect the repository: a runner must be online in under 60 s.
#   B. Wait for a workflow run (pushed by someone while this waits): it must succeed on that runner,
#      and its log tells what a job can see of the runner configuration.
#   C. Restart Ruche: nothing is left on GitHub, then the repository is served again without a click.
#   D. Disconnect: nothing is left on GitHub or on disk.
# Only touches the process it starts and the runners whose name starts with its own random prefix.
#
# Environment:
#   RUCHE_TEST_GITHUB_API_URL, RUCHE_TEST_GITHUB_API_VERSION   API address and version
#   RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE                       file with the token (mode 0600)
#   RUCHE_TEST_GITHUB_REPO                                     owner/name of the throwaway repository
#   RUCHE_TEST_RUNNER_DIR                                      extracted official runner
#   RUCHE_TEST_RUNNER_LABEL                                    label the workflow asks for
#   RUCHE_TEST_WORKFLOW_BRANCH                                 branch whose pushes start the workflow
#   RUCHE_TEST_SANDBOX                    none (default) or bwrap
#   RUCHE_TEST_BWRAP_PATH, RUCHE_TEST_SANDBOX_RO_BINDS, RUCHE_TEST_SANDBOX_SYMLINKS    for bwrap
#   RUCHE_TEST_SANDBOX_PATH               PATH inside the sandbox (default: the current PATH)
#   RUCHE_TEST_PASS_ENV                   names of variables to pass to the runner (default: proxies)
#   RUCHE_TEST_JOB_WAIT_SECS              how long to wait for the workflow run (default 300)
#   RUCHE_TEST_BIN                        a built ruche to use (default: build the release binary here)
#   RUCHE_TEST_EXTRA_ENV                  more RUCHE_* settings for Ruche, space separated (limits, memory guard)
#   RUCHE_TEST_EXPECT_NICE                when set, the runner process must have this niceness (limits check)
set -euo pipefail
: "${RUCHE_TEST_GITHUB_API_URL:?}" "${RUCHE_TEST_GITHUB_API_VERSION:?}" "${RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE:?}"
: "${RUCHE_TEST_GITHUB_REPO:?}" "${RUCHE_TEST_RUNNER_DIR:?}" "${RUCHE_TEST_RUNNER_LABEL:?}" "${RUCHE_TEST_WORKFLOW_BRANCH:?}"
SANDBOX=${RUCHE_TEST_SANDBOX:-none}
ONLINE_MAX_S=${CHECK_ONLINE_MAX_SECS:-60}
JOB_WAIT_S=${RUCHE_TEST_JOB_WAIT_SECS:-300}
REPO=$RUCHE_TEST_GITHUB_REPO
API=$RUCHE_TEST_GITHUB_API_URL
TOKEN_FILE=$RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE

if [ -n "${RUCHE_TEST_BIN:-}" ]; then
  bin=$RUCHE_TEST_BIN
else
  cargo build --release -j 2 --quiet
  bin="$PWD/target/release/ruche"
fi
work=$(mktemp -d "${TMPDIR:-.}/e2e-connect.XXXXXX")
pid=""
fail=0
cleanup() { [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && kill -TERM "$pid" 2>/dev/null; rm -rf "$work"; }
trap cleanup EXIT
say() { printf '%s\n' "$*"; }
bad() { printf 'FAILED: %s\n' "$*" >&2; fail=1; }

umask 077
mkdir -p "$work/data"
printf 'password-for-the-e2e\n' > "$work/ui-password"
prefix="ruche-e2e-$(head -c3 /dev/urandom | od -An -tx1 | tr -d ' \n')-"
pass_env=${RUCHE_TEST_PASS_ENV:-HTTP_PROXY,HTTPS_PROXY,http_proxy,https_proxy,NO_PROXY,no_proxy,ALL_PROXY,all_proxy,SSL_CERT_FILE}

gh() { # curl against the API with the token kept out of the command line
  printf 'header = "Authorization: Bearer %s"\n' "$(tr -d '\n\r' < "$TOKEN_FILE")" \
    | curl -sS -K - -H 'Accept: application/vnd.github+json' -H "X-GitHub-Api-Version: $RUCHE_TEST_GITHUB_API_VERSION" -A ruche-e2e "$@"
}
my_runners() { # names of the runners of this run, one per line
  gh "$API/repos/$REPO/actions/runners?per_page=100" | python3 -I -c "
import json,sys
for r in json.load(sys.stdin)['runners']:
    if r['name'].startswith('$prefix'): print(r['name'], r['status'])"
}

start_ruche() {
  local port=$1
  local envs=(
    RUCHE_DATA_DIR="$work/data" RUCHE_MODE=jit RUCHE_LOG_LEVEL=info RUCHE_LOG_FILE="$work/ruche.log"
    RUCHE_SHUTDOWN_GRACE_SECS=20 RUCHE_RESTART_BACKOFF_MIN_SECS=2 RUCHE_RESTART_BACKOFF_MAX_SECS=60
    RUCHE_RUNNER_DIR="$RUCHE_TEST_RUNNER_DIR" RUCHE_RUNNER_ENTRYPOINT=bin/Runner.Listener RUCHE_RUNNER_ARGS=run RUCHE_RUNNER_CHECK_ARGS=--version
    RUCHE_RUNNER_NAME_PREFIX="$prefix" RUCHE_RUNNER_LABELS="self-hosted,Linux,X64,$RUCHE_TEST_RUNNER_LABEL"
    RUCHE_SANDBOX="$SANDBOX" RUCHE_SANDBOX_PATH="${RUCHE_TEST_SANDBOX_PATH:-$PATH}" RUCHE_SANDBOX_PASS_ENV="$pass_env"
    RUCHE_GITHUB_API_URL="$API" RUCHE_GITHUB_API_VERSION="$RUCHE_TEST_GITHUB_API_VERSION"
    RUCHE_GITHUB_AUTH=token RUCHE_GITHUB_TOKEN_FILE="$TOKEN_FILE" RUCHE_GITHUB_HTTP_TIMEOUT_SECS=30 RUCHE_GITHUB_REPO_LIST_TTL_SECS=300
    RUCHE_GITHUB_RUNNER_GROUP_ID=1 RUCHE_POLL_INTERVAL_SECS=5 RUCHE_IDLE_RUNNERS=1 RUCHE_MAX_CONCURRENT_JOBS=2
    RUCHE_BIND_ADDR="127.0.0.1:$port" RUCHE_UI_PASSWORD_FILE="$work/ui-password"
    RUCHE_UI_SESSION_TTL_SECS=3600 RUCHE_UI_LOGIN_MAX_FAILURES=5 RUCHE_UI_LOGIN_LOCK_SECS=60
    RUCHE_UI_SSE_KEEPALIVE_SECS=15 RUCHE_UI_SSE_MAX_STREAMS=8 RUCHE_LOG_BUFFER_LINES=200
  )
  # shellcheck disable=SC2206
  [ -n "${RUCHE_TEST_EXTRA_ENV:-}" ] && envs+=(${RUCHE_TEST_EXTRA_ENV})
  [ -n "${RUCHE_TEST_BWRAP_PATH:-}" ] && envs+=(RUCHE_BWRAP_PATH="$RUCHE_TEST_BWRAP_PATH" RUCHE_SANDBOX_NET=host)
  [ -n "${RUCHE_TEST_SANDBOX_RO_BINDS:-}" ] && envs+=(RUCHE_SANDBOX_RO_BINDS="$RUCHE_TEST_SANDBOX_RO_BINDS")
  [ -n "${RUCHE_TEST_SANDBOX_SYMLINKS:-}" ] && envs+=(RUCHE_SANDBOX_SYMLINKS="$RUCHE_TEST_SANDBOX_SYMLINKS")
  env "${envs[@]}" "$bin" run >>"$work/stdout" 2>&1 &
  pid=$!
}

port=$((20000 + RANDOM % 40000))
base="http://127.0.0.1:$port"
wait_up() { for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base/health" 2>/dev/null && return 0; sleep 0.1; done; return 1; }
login() {
  cookie=$(curl -fsS -o /dev/null -D - -H "Origin: $base" --data-urlencode 'password=password-for-the-e2e' "$base/login" \
    | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
  [ -n "$cookie" ]
}
page() { curl -fsS -H "Cookie: $cookie" "$base/"; }
csrf() { page | grep -o 'name="csrf" value="[0-9a-f]*"' | head -1 | sed 's/.*value="//; s/"//'; }
post() { curl -sS -o /dev/null -w '%{http_code}' -H "Origin: $base" -H "Cookie: $cookie" --data-urlencode "csrf=$(csrf)" "$base$1"; }
idle_count() { page | python3 -I -c "
import re,sys
html=sys.stdin.read()
row=re.search(r'<tr><td>$REPO</td>.*?</tr>', html, re.S)
print(len(re.findall(r'class=\"slot idle\"', row.group(0))) if row else 0)" ; }
wait_idle() { # seconds -> prints elapsed or fails
  local limit=$1 t0 now
  t0=$(date +%s.%N)
  while :; do
    [ "$(idle_count)" -ge 1 ] && { awk -v a="$(date +%s.%N)" -v b="$t0" 'BEGIN{printf "%.1f", a-b}'; return 0; }
    now=$(date +%s.%N)
    awk -v a="$now" -v b="$t0" -v l="$limit" 'BEGIN{exit !(a-b>l)}' && return 1
    sleep 0.5
  done
}

start_ruche "$port"
wait_up || { bad "Ruche did not start"; cat "$work/stdout" >&2; exit 1; }
login || { bad "login failed"; exit 1; }
for _ in $(seq 1 100); do grep -q 'loaded [0-9]* repositories' "$work/ruche.log" 2>/dev/null && break; sleep 0.2; done

# A. Connect
before=$(my_runners | wc -l)
[ "$before" -eq 0 ] || bad "runners with this prefix before the start: $before"
code=$(post "/repos/$REPO/connect")
[ "$code" = 303 ] || { bad "connect answered $code"; exit 1; }
if elapsed=$(wait_idle "$ONLINE_MAX_S"); then
  say "A. connect: runner idle on the dashboard after ${elapsed} s (budget ${ONLINE_MAX_S} s)"
else
  bad "A. no idle runner within ${ONLINE_MAX_S} s"; tail -5 "$work/ruche.log" >&2; exit 1
fi
rss_kb=$(awk '/^VmRSS:/ {print $2}' "/proc/$pid/status")
say "A. Ruche's own memory with one idle runner: ${rss_kb} KiB (budget $((${CHECK_RSS_MAX_MB:-30} * 1024)) KiB; the runner process is separate)"
[ "$rss_kb" -le $((${CHECK_RSS_MAX_MB:-30} * 1024)) ] || bad "A. Ruche uses too much memory"
if [ -n "${RUCHE_TEST_EXPECT_NICE:-}" ]; then
  # The listener is a child of Ruche (no sandbox in this run); the limits are inherited by its jobs.
  child=$(pgrep -P "$pid" | head -1)
  nice_v=$(awk '{print $19}' "/proc/$child/stat" 2>/dev/null || echo ?)
  cpus_v=$(awk '/^Cpus_allowed_list:/ {print $2}' "/proc/$child/status" 2>/dev/null || echo ?)
  say "A. limits on the runner process: nice $nice_v, cpus $cpus_v"
  [ "$nice_v" = "$RUCHE_TEST_EXPECT_NICE" ] || bad "A. niceness $nice_v instead of $RUCHE_TEST_EXPECT_NICE"
fi
status=$(my_runners)
echo "$status" | grep -q ' online$' && say "A. GitHub sees: $(echo "$status" | sed "s/$prefix/<prefix>/" | tr '\n' ';')" || bad "A. GitHub does not list an online runner: $status"

# B. A workflow run, pushed by someone while we wait
since=$(date -u +%Y-%m-%dT%H:%M:%SZ)
say "WAITING_FOR_JOB branch=$RUCHE_TEST_WORKFLOW_BRANCH since=$since"
run_id=""
deadline=$(( $(date +%s) + JOB_WAIT_S ))
while [ "$(date +%s)" -lt "$deadline" ]; do
  run=$(gh "$API/repos/$REPO/actions/runs?branch=$RUCHE_TEST_WORKFLOW_BRANCH&created=%3E$since&per_page=5" | python3 -I -c "
import json,sys
d=json.load(sys.stdin)
r=[x for x in d.get('workflow_runs',[]) if x['status']=='completed']
print(r[0]['id'], r[0]['conclusion']) if r else print('')")
  [ -n "$run" ] && { run_id=${run%% *}; conclusion=${run##* }; break; }
  sleep 3
done
if [ -z "$run_id" ]; then bad "B. no completed workflow run within ${JOB_WAIT_S} s"
else
  say "B. workflow run $run_id finished: $conclusion"
  [ "$conclusion" = success ] || bad "B. the run did not succeed"
  job=$(gh "$API/repos/$REPO/actions/runs/$run_id/jobs" | python3 -I -c "
import json,sys
j=json.load(sys.stdin)['jobs'][0]
print(j['id'], j['conclusion'], j.get('runner_name') or '')")
  job_id=${job%% *}; runner_name=${job##* }
  case "$runner_name" in "$prefix"*) say "B. the job ran on a Ruche runner ($prefix...)";; *) bad "B. the job ran on '$runner_name'";; esac
  loc=$(gh -D - -o /dev/null "$API/repos/$REPO/actions/jobs/$job_id/logs" | tr -d '\r' | awk 'tolower($1)=="location:"{print $2}')
  if [ -n "$loc" ]; then
    curl -sS "$loc" | sed 's/^[0-9T:.Z-]* //' | grep -E 'hello from|JIT_|RUCHE_VARS|ROOT_|JOB_' | sed 's/^/   job says: /' || true
  fi
fi
for _ in $(seq 1 60); do
  gone=$(my_runners | grep -c . || true)
  [ "$gone" -le 1 ] && break; sleep 1
done
say "B. after the job: $(my_runners | wc -l) runner(s) of this run on GitHub (the replacement)"
wait_idle 60 >/dev/null && say "B. a new idle runner replaced the finished one" || bad "B. no replacement runner"

# C. Restart
kill -TERM "$pid"; code=0; wait "$pid" || code=$?; pid=""
[ "$code" -eq 0 ] || bad "C. unclean stop ($code)"
left=$(my_runners | wc -l)
[ "$left" -eq 0 ] && say "C. stop: exit code 0, no runner left on GitHub" || bad "C. $left runner(s) left on GitHub after the stop"
slots=$(ls -A "$work/data/slots" 2>/dev/null | wc -l)
[ "$slots" -eq 0 ] && say "C. stop: no slot directory left" || bad "C. $slots slot directory(ies) left"
grep -q "$REPO" "$work/data/state.json" && say "C. state file keeps the connection" || bad "C. the connection was not kept"
start_ruche "$port"
wait_up || { bad "C. Ruche did not restart"; exit 1; }
login
if elapsed=$(wait_idle "$ONLINE_MAX_S"); then say "C. restart: runner idle again after ${elapsed} s, without any click"; else bad "C. no runner after the restart"; fi

# D. Disconnect
code=$(post "/repos/$REPO/disconnect")
[ "$code" = 303 ] && say "D. disconnect answered 303" || bad "D. disconnect answered $code"
left=$(my_runners | wc -l)
[ "$left" -eq 0 ] && say "D. nothing left on GitHub" || bad "D. $left runner(s) left on GitHub"
slots=$(ls -A "$work/data/slots" 2>/dev/null | wc -l)
[ "$slots" -eq 0 ] && say "D. nothing left in the slot directories" || bad "D. $slots slot directory(ies) left"
grep -q "$REPO" "$work/data/state.json" && bad "D. the repository is still in the state file" || say "D. the repository is gone from the state file"
sleep 6
[ "$(my_runners | wc -l)" -eq 0 ] && say "D. nothing was created again afterwards" || bad "D. a runner appeared after the disconnection"
kill -TERM "$pid"; code=0; wait "$pid" || code=$?; pid=""
[ "$code" -eq 0 ] || bad "D. unclean stop ($code)"

# No secret anywhere Ruche wrote
token=$(tr -d '\n\r' < "$TOKEN_FILE")
if grep -rqF -- "$token" "$work/ruche.log" "$work/stdout" "$work/data" 2>/dev/null; then bad "the token leaked into a file"; fi
grep -qE 'encoded_jit_config|ACTIONS_RUNNER_INPUT_JITCONFIG=' "$work/ruche.log" "$work/stdout" 2>/dev/null && bad "a runner configuration leaked into the logs"
[ "$(my_runners | wc -l)" -eq 0 ] || bad "runners of this run are still on GitHub"
[ $fail -eq 0 ] && say "e2e real connect: ok"
exit $fail
