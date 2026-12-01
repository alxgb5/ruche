#!/usr/bin/env bash
# Opt-in end-to-end check of the `persistent` mode against the real GitHub API and a throwaway
# repository. Needs the maintainer's approval and a token limited to that repository
# (Administration: read and write, Actions: read). What it does:
#   0. Copy the official runner (hard links) and configure it by hand with the official config.sh
#      (registration token asked to the API, passed to config.sh in its environment only).
#   A. Start Ruche in persistent mode: the runner must come online without any click.
#   B. Wait for a workflow run (pushed by someone while this waits): it must succeed on that runner.
#   C. Kill the runner process: Ruche must start it again, and it must come back online.
#   D. Stop Ruche: clean exit, the runner stays registered but offline (the registration is the
#      operator's), then this script deletes it from GitHub.
# Only touches the process it starts and the runner whose name starts with its own random prefix.
#
# Environment: same RUCHE_TEST_* variables as scripts/e2e-real-connect.sh (RUCHE_TEST_RUNNER_DIR is
# the pristine extracted official runner, it is copied, never modified).
set -euo pipefail
: "${RUCHE_TEST_GITHUB_API_URL:?}" "${RUCHE_TEST_GITHUB_API_VERSION:?}" "${RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE:?}"
: "${RUCHE_TEST_GITHUB_REPO:?}" "${RUCHE_TEST_RUNNER_DIR:?}" "${RUCHE_TEST_RUNNER_LABEL:?}" "${RUCHE_TEST_WORKFLOW_BRANCH:?}"
SANDBOX=${RUCHE_TEST_SANDBOX:-none}
ONLINE_MAX_S=${CHECK_ONLINE_MAX_SECS:-60}
JOB_WAIT_S=${RUCHE_TEST_JOB_WAIT_SECS:-300}
RECOVER_MAX_S=${RUCHE_TEST_RECOVER_SECS:-240}
REPO=$RUCHE_TEST_GITHUB_REPO
API=$RUCHE_TEST_GITHUB_API_URL
TOKEN_FILE=$RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE

if [ -n "${RUCHE_TEST_BIN:-}" ]; then
  bin=$RUCHE_TEST_BIN
else
  cargo build --release -j 2 --quiet
  bin="$PWD/target/release/ruche"
fi
work=$(mktemp -d "${TMPDIR:-.}/e2e-persistent.XXXXXX")
pid=""
fail=0
name="ruche-e2e-$(head -c3 /dev/urandom | od -An -tx1 | tr -d ' \n')"
say() { printf '%s\n' "$*"; }
bad() { printf 'FAILED: %s\n' "$*" >&2; fail=1; }

gh() { # curl against the API with the token kept out of the command line
  printf 'header = "Authorization: Bearer %s"\n' "$(tr -d '\n\r' < "$TOKEN_FILE")" \
    | curl -sS -K - -H 'Accept: application/vnd.github+json' -H "X-GitHub-Api-Version: $RUCHE_TEST_GITHUB_API_VERSION" -A ruche-e2e "$@"
}
my_runner() { # "id status" of the runner of this run, empty when there is none
  gh "$API/repos/$REPO/actions/runners?per_page=100" | python3 -I -c "
import json,sys
for r in json.load(sys.stdin)['runners']:
    if r['name'] == '$name': print(r['id'], r['status'])"
}
delete_runner() {
  local id
  id=$(my_runner | awk '{print $1}')
  [ -n "$id" ] && gh -o /dev/null -X DELETE "$API/repos/$REPO/actions/runners/$id" || true
}
cleanup() {
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && kill -TERM "$pid" 2>/dev/null && wait "$pid" 2>/dev/null || true
  delete_runner
  rm -rf "$work"
}
trap cleanup EXIT

umask 077
mkdir -p "$work/data"
printf 'password-for-the-e2e\n' > "$work/ui-password"
pass_env=${RUCHE_TEST_PASS_ENV:-HTTP_PROXY,HTTPS_PROXY,http_proxy,https_proxy,NO_PROXY,no_proxy,ALL_PROXY,all_proxy,SSL_CERT_FILE}

# 0. A runner configured by hand
cp -al "$RUCHE_TEST_RUNNER_DIR" "$work/runner" 2>/dev/null || cp -a "$RUCHE_TEST_RUNNER_DIR" "$work/runner"
reg=$(gh -X POST "$API/repos/$REPO/actions/runners/registration-token" | python3 -I -c "import json,sys; print(json.load(sys.stdin)['token'])")
(
  cd "$work/runner"
  ACTIONS_RUNNER_INPUT_TOKEN="$reg" ./config.sh --unattended --disableupdate --replace \
    --url "https://github.com/$REPO" --name "$name" --work _work \
    --labels "self-hosted,Linux,X64,$RUCHE_TEST_RUNNER_LABEL" > "$work/config.out" 2>&1
) || { bad "0. config.sh failed"; tail -5 "$work/config.out" | sed "s/$reg/[token]/g" >&2; exit 1; }
unset reg
[ -f "$work/runner/.runner" ] && say "0. runner configured by hand ($work/runner/.runner exists)" || { bad "0. no .runner file"; exit 1; }

port=$((20000 + RANDOM % 40000))
base="http://127.0.0.1:$port"
start_ruche() {
  local envs=(
    RUCHE_DATA_DIR="$work/data" RUCHE_MODE=persistent RUCHE_LOG_LEVEL=info RUCHE_LOG_FILE="$work/ruche.log"
    RUCHE_SHUTDOWN_GRACE_SECS=20 RUCHE_RESTART_BACKOFF_MIN_SECS=2 RUCHE_RESTART_BACKOFF_MAX_SECS=60
    RUCHE_RUNNER_DIR="$work/runner" RUCHE_RUNNER_ENTRYPOINT=bin/Runner.Listener RUCHE_RUNNER_ARGS=run RUCHE_RUNNER_CHECK_ARGS=--version
    RUCHE_SANDBOX="$SANDBOX" RUCHE_SANDBOX_PATH="${RUCHE_TEST_SANDBOX_PATH:-$PATH}" RUCHE_SANDBOX_PASS_ENV="$pass_env"
    RUCHE_GITHUB_API_URL="$API" RUCHE_GITHUB_API_VERSION="$RUCHE_TEST_GITHUB_API_VERSION"
    RUCHE_GITHUB_AUTH=token RUCHE_GITHUB_TOKEN_FILE="$TOKEN_FILE" RUCHE_GITHUB_HTTP_TIMEOUT_SECS=30 RUCHE_GITHUB_REPO_LIST_TTL_SECS=300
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
wait_up() { for _ in $(seq 1 100); do curl -fsS -o /dev/null "$base/health" 2>/dev/null && return 0; sleep 0.1; done; return 1; }
login() {
  cookie=$(curl -fsS -o /dev/null -D - -H "Origin: $base" --data-urlencode 'password=password-for-the-e2e' "$base/login" \
    | tr -d '\r' | awk -F': ' 'tolower($1)=="set-cookie"{split($2,a,";"); print a[1]}')
  [ -n "$cookie" ]
}
page() { curl -fsS -H "Cookie: $cookie" "$base/"; }
phase() { page | grep -o 'class="slot [a-z]*"' | head -1 | sed 's/.*slot //; s/"//'; }
wait_phase() { # phase seconds
  local t0=$SECONDS
  while [ $((SECONDS - t0)) -le "$2" ]; do [ "$(phase)" = "$1" ] && { echo $((SECONDS - t0)); return 0; }; sleep 0.5; done
  return 1
}
runner_pid() { pgrep -P "$pid" -f 'Runner.Listener' | head -1; }
online() { [ "$(my_runner | awk '{print $2}')" = online ]; }
wait_online() { local t0=$SECONDS; while [ $((SECONDS - t0)) -le "$1" ]; do online && return 0; sleep 1; done; return 1; }

# A. Start
start_ruche
wait_up || { bad "Ruche did not start"; cat "$work/stdout" >&2; exit 1; }
login || { bad "login failed"; exit 1; }
if elapsed=$(wait_phase idle "$ONLINE_MAX_S"); then say "A. the dashboard shows the runner idle after ${elapsed} s (budget ${ONLINE_MAX_S} s), no click needed"
else bad "A. the runner is not idle within ${ONLINE_MAX_S} s"; tail -5 "$work/ruche.log" >&2; exit 1; fi
wait_online 30 && say "A. GitHub sees the runner online" || bad "A. GitHub does not see the runner online"
page | grep -q 'not managed in this mode' && say "A. the repository list says repositories are not managed in this mode" || bad "A. no 'not managed' note"
rss_kb=$(awk '/^VmRSS:/ {print $2}' "/proc/$pid/status")
say "A. Ruche's own memory with its runner: ${rss_kb} KiB (budget $((${CHECK_RSS_MAX_MB:-30} * 1024)) KiB)"
[ "$rss_kb" -le $((${CHECK_RSS_MAX_MB:-30} * 1024)) ] || bad "A. Ruche uses too much memory"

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
  runner_name=${job##* }
  [ "$runner_name" = "$name" ] && say "B. the job ran on the runner prepared by hand" || bad "B. the job ran on '$runner_name'"
fi
wait_phase idle 60 >/dev/null && say "B. the same runner is idle again after the job (no new registration)" || bad "B. the runner is not idle after the job"

# C. The runner process dies
old=$(runner_pid || true)
if [ -n "$old" ]; then
  kill -KILL "$old"
  t0=$SECONDS
  new=""
  while [ $((SECONDS - t0)) -le 60 ]; do
    new=$(runner_pid || true)
    [ -n "$new" ] && [ "$new" != "$old" ] && break
    new=""; sleep 0.5
  done
  [ -n "$new" ] && say "C. killed the runner: Ruche started it again after $((SECONDS - t0)) s" || bad "C. the runner was not started again"
  # A killed runner leaves its session on GitHub: the new one waits (retries every 30 s) until GitHub drops it.
  if elapsed=$(wait_phase idle "$RECOVER_MAX_S"); then say "C. the dashboard shows it idle again after ${elapsed} s (stale session on GitHub included)"; else bad "C. not idle again within ${RECOVER_MAX_S} s"; fi
  wait_online 60 && say "C. GitHub sees it online again, same registration" || bad "C. not online again"
else
  bad "C. cannot find the runner process (children of Ruche: $(pgrep -P "$pid" | tr '\n' ' '))"
fi

# D. Stop
kill -TERM "$pid"; code=0; wait "$pid" || code=$?; pid=""
[ "$code" -eq 0 ] && say "D. stop: exit code 0" || bad "D. unclean stop ($code)"
sleep 3
left=$(pgrep -f "$work/runner" | wc -l || true)
[ "$left" -eq 0 ] && say "D. no runner process left" || bad "D. $left process(es) still use the runner directory"
[ -f "$work/runner/.runner" ] && say "D. the registration files were left alone" || bad "D. the registration is gone"
for _ in $(seq 1 30); do [ "$(my_runner | awk '{print $2}')" = offline ] && break; sleep 2; done
[ "$(my_runner | awk '{print $2}')" = offline ] && say "D. GitHub shows the runner offline (still registered: it is the operator's)" || bad "D. unexpected state on GitHub: $(my_runner)"
delete_runner
[ -z "$(my_runner)" ] && say "D. runner deleted from GitHub by this script" || bad "D. the runner is still on GitHub"

# No secret anywhere Ruche wrote
token=$(tr -d '\n\r' < "$TOKEN_FILE")
if grep -rqF -- "$token" "$work/ruche.log" "$work/stdout" "$work/data" 2>/dev/null; then bad "the token leaked into a file"; fi
grep -qE 'ACTIONS_RUNNER_INPUT_JITCONFIG=|ACTIONS_RUNNER_INPUT_TOKEN' "$work/ruche.log" "$work/stdout" 2>/dev/null && bad "a runner secret leaked into the logs"
[ $fail -eq 0 ] && say "e2e real persistent: ok"
exit $fail
