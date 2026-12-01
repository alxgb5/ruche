#!/usr/bin/env bash
# Opt-in end-to-end check of the runner updater against the real runner releases and a throwaway
# repository. Needs the maintainer's approval and a token limited to that repository
# (Administration: read and write). What it does:
#   0. Copy an OLDER official runner (hard links) and configure it by hand with the official config.sh.
#   A. Start Ruche in persistent mode with the updater on: it must download the latest official
#      release, check its SHA-256 against the release notes, replace the runner and start it again.
#   B. The new runner reports the new version, the registration files are untouched, the runner is
#      online on GitHub again, nothing is left over (staging, old copy, download).
#   C. Stop Ruche (exit code 0); the script deletes the runner from GitHub.
# Only touches the process it starts and the runner whose name starts with its own random prefix.
#
# Environment (same style as scripts/e2e-real-persistent.sh):
#   RUCHE_TEST_GITHUB_API_URL, RUCHE_TEST_GITHUB_API_VERSION, RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE,
#   RUCHE_TEST_GITHUB_REPO, RUCHE_TEST_RUNNER_DIR (pristine OLDER runner, copied, never modified),
#   RUCHE_TEST_RUNNER_LABEL, RUCHE_TEST_RELEASES_API_URL (latest-release address of the runner),
#   RUCHE_TEST_ASSET_PATTERN (archive name with {version}), RUCHE_TEST_BIN, RUCHE_TEST_PASS_ENV,
#   RUCHE_TEST_UPDATE_WAIT_SECS (default 600).
set -euo pipefail
: "${RUCHE_TEST_GITHUB_API_URL:?}" "${RUCHE_TEST_GITHUB_API_VERSION:?}" "${RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE:?}"
: "${RUCHE_TEST_GITHUB_REPO:?}" "${RUCHE_TEST_RUNNER_DIR:?}" "${RUCHE_TEST_RUNNER_LABEL:?}"
: "${RUCHE_TEST_RELEASES_API_URL:?}" "${RUCHE_TEST_ASSET_PATTERN:?}"
WAIT_S=${RUCHE_TEST_UPDATE_WAIT_SECS:-600}
REPO=$RUCHE_TEST_GITHUB_REPO
API=$RUCHE_TEST_GITHUB_API_URL
TOKEN_FILE=$RUCHE_TEST_GITHUB_TOKEN_SANDBOX_FILE

if [ -n "${RUCHE_TEST_BIN:-}" ]; then bin=$RUCHE_TEST_BIN; else cargo build --release -j 2 --quiet; bin="$PWD/target/release/ruche"; fi
work=$(mktemp -d "${TMPDIR:-.}/e2e-update.XXXXXX")
pid=""; fail=0
name="ruche-e2e-$(head -c3 /dev/urandom | od -An -tx1 | tr -d ' \n')"
say() { printf '%s\n' "$*"; }
bad() { printf 'FAILED: %s\n' "$*" >&2; fail=1; }
gh() {
  printf 'header = "Authorization: Bearer %s"\n' "$(tr -d '\n\r' < "$TOKEN_FILE")" \
    | curl -sS -K - -H 'Accept: application/vnd.github+json' -H "X-GitHub-Api-Version: $RUCHE_TEST_GITHUB_API_VERSION" -A ruche-e2e "$@"
}
my_runner() {
  gh "$API/repos/$REPO/actions/runners?per_page=100" | python3 -I -c "
import json,sys
for r in json.load(sys.stdin)['runners']:
    if r['name'] == '$name': print(r['id'], r['status'])"
}
delete_runner() { local id; id=$(my_runner | awk '{print $1}'); [ -n "$id" ] && gh -o /dev/null -X DELETE "$API/repos/$REPO/actions/runners/$id" || true; }
cleanup() {
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && kill -TERM "$pid" 2>/dev/null && wait "$pid" 2>/dev/null || true
  delete_runner; rm -rf "$work"
}
trap cleanup EXIT
umask 077
mkdir -p "$work/data"
pass_env=${RUCHE_TEST_PASS_ENV:-HTTP_PROXY,HTTPS_PROXY,http_proxy,https_proxy,NO_PROXY,no_proxy,ALL_PROXY,all_proxy,SSL_CERT_FILE}

# 0. An older runner, configured by hand
cp -al "$RUCHE_TEST_RUNNER_DIR" "$work/runner" 2>/dev/null || cp -a "$RUCHE_TEST_RUNNER_DIR" "$work/runner"
old=$("$work/runner/bin/Runner.Listener" --version)
reg=$(gh -X POST "$API/repos/$REPO/actions/runners/registration-token" | python3 -I -c "import json,sys; print(json.load(sys.stdin)['token'])")
( cd "$work/runner"
  ACTIONS_RUNNER_INPUT_TOKEN="$reg" ./config.sh --unattended --disableupdate --replace \
    --url "https://github.com/$REPO" --name "$name" --work _work \
    --labels "self-hosted,Linux,X64,$RUCHE_TEST_RUNNER_LABEL" > "$work/config.out" 2>&1
) || { bad "0. config.sh failed"; tail -5 "$work/config.out" | sed "s/$reg/[token]/g" >&2; exit 1; }
unset reg
say "0. older runner $old configured by hand"
sum_before=$(sha256sum "$work/runner/.runner" "$work/runner/.credentials" "$work/runner/.credentials_rsaparams" | awk '{print $1}' | tr '\n' ' ')

# A. Ruche with the updater on
env RUCHE_DATA_DIR="$work/data" RUCHE_MODE=persistent RUCHE_LOG_LEVEL=info RUCHE_LOG_FILE="$work/ruche.log" \
  RUCHE_SHUTDOWN_GRACE_SECS=20 RUCHE_RESTART_BACKOFF_MIN_SECS=2 RUCHE_RESTART_BACKOFF_MAX_SECS=60 \
  RUCHE_RUNNER_DIR="$work/runner" RUCHE_RUNNER_ENTRYPOINT=bin/Runner.Listener RUCHE_RUNNER_ARGS=run RUCHE_RUNNER_CHECK_ARGS=--version \
  RUCHE_SANDBOX="${RUCHE_TEST_SANDBOX:-none}" RUCHE_SANDBOX_PATH="${RUCHE_TEST_SANDBOX_PATH:-$PATH}" RUCHE_SANDBOX_PASS_ENV="$pass_env" \
  RUCHE_RUNNER_AUTO_UPDATE=true RUCHE_RUNNER_RELEASES_API_URL="$RUCHE_TEST_RELEASES_API_URL" RUCHE_RUNNER_ASSET_PATTERN="$RUCHE_TEST_ASSET_PATTERN" \
  RUCHE_RUNNER_UPDATE_INTERVAL_SECS=3600 RUCHE_RUNNER_UPDATE_MAX_DOWNLOAD_MB=400 RUCHE_RUNNER_UPDATE_MAX_UNPACKED_MB=1500 RUCHE_RUNNER_UPDATE_TIMEOUT_SECS=600 \
  "$bin" run >>"$work/stdout" 2>&1 &
pid=$!
t0=$SECONDS
while [ $((SECONDS - t0)) -le "$WAIT_S" ]; do
  grep -q 'runner updated from' "$work/ruche.log" 2>/dev/null && break
  grep -q 'runner update failed' "$work/ruche.log" 2>/dev/null && break
  kill -0 "$pid" 2>/dev/null || break
  sleep 2
done
if grep -q 'runner updated from' "$work/ruche.log"; then
  say "A. $(grep -o 'runner updated from [0-9.]* to [0-9.]*' "$work/ruche.log" | head -1) after $((SECONDS - t0)) s"
else
  bad "A. no update: $(grep -E 'update' "$work/ruche.log" | tail -2)"; exit 1
fi

# B. The result
new=$("$work/runner/bin/Runner.Listener" --version)
[ "$new" != "$old" ] && say "B. the program in the runner directory now reports $new" || bad "B. still $old"
sum_after=$(sha256sum "$work/runner/.runner" "$work/runner/.credentials" "$work/runner/.credentials_rsaparams" | awk '{print $1}' | tr '\n' ' ')
[ "$sum_before" = "$sum_after" ] && say "B. the registration files are byte for byte the same" || bad "B. the registration files changed"
online=0
for _ in $(seq 1 60); do [ "$(my_runner | awk '{print $2}')" = online ] && { online=1; break; }; sleep 2; done
[ $online = 1 ] && say "B. GitHub sees the same runner online again (no new registration)" || bad "B. the runner is not online"
left=$(ls -A "$work" "$work/data/updates" 2>/dev/null | grep -c 'ruche-\|\.part' || true)
[ "$left" -eq 0 ] && say "B. no staging directory, old copy or download left" || bad "B. leftovers: $(ls -A "$work" "$work/data/updates")"
pgrep -f "$work/runner/bin/Runner.Listener" >/dev/null && say "B. the new runner process is running" || bad "B. no runner process"

# C. Stop
kill -TERM "$pid"; code=0; wait "$pid" || code=$?; pid=""
[ "$code" -eq 0 ] && say "C. stop: exit code 0" || bad "C. unclean stop ($code)"
delete_runner
[ -z "$(my_runner)" ] && say "C. runner deleted from GitHub by this script" || bad "C. runner still on GitHub"
token=$(tr -d '\n\r' < "$TOKEN_FILE")
grep -rqF -- "$token" "$work/ruche.log" "$work/stdout" "$work/data" 2>/dev/null && bad "the token leaked into a file"
grep -qE 'ACTIONS_RUNNER_INPUT_TOKEN|JITCONFIG=' "$work/ruche.log" "$work/stdout" 2>/dev/null && bad "a runner secret leaked into the logs"
[ $fail -eq 0 ] && say "e2e real update: ok"
exit $fail
