#!/usr/bin/env bash
# Fails when a commit of this branch (compared with the base branch) has an author or committer
# other than the allowed identity, or carries the name of an agent or an internal id in its
# identity or its message. A `Co-authored-by:` trailer may only name an allowed identity.
#
# Environment:
#   CHECK_COMMIT_IDENTITY  the identity (or identities, one per line or separated by `;`) allowed for
#                          author AND committer, as `Name <email>`. Unset: this rule is skipped and the
#                          output says so (a contributor's own commits are not this repository's policy
#                          for its bot); the name rule below always applies.
#   CHECK_COMMIT_BASE      branch to compare with (default origin/main; when it does not exist the
#                          check is skipped and says so)
#   CHECK_COMMIT_HEAD      last commit of the branch (default HEAD). CI sets it to the head of the pull
#                          request: what it checks out is a merge commit that GitHub makes for the test,
#                          signed by whoever opened the request, and is never part of the history.
# The names that must not appear in a message are in scripts/agent-names.regex (also used by the
# privacy check). An author or committer is searched for a shorter list kept in this script: agents and
# internal ids. A person's own name is a normal identity, also when no allowed identity is set (CI).
# The allowed identity itself is never searched, so a `Co-authored-by:` trailer for an agent fails
# twice: it is not an allowed identity and it carries a forbidden name.
# Usage: scripts/check-commits.sh      scripts/check-commits.sh --self-test
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
names=$(cat "$here/agent-names.regex")
identity_names='(lucien|natsu|gabriel|openbot|agent-[0-9a-f]{8})' # agents and internal ids only

check_range() { # repo-dir base
  local dir=$1 base=$2 head=${CHECK_COMMIT_HEAD:-HEAD} status=0 line hash an ae cn ce msg allowed scrub who_scrub
  if ! git -C "$dir" rev-parse --verify -q "$base" >/dev/null; then
    echo "commit check: base '$base' not found, skipped"; return 0
  fi
  allowed=$(printf '%s' "${CHECK_COMMIT_IDENTITY:-}" | tr ';' '\n' | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' -e '/^$/d')
  if [ -z "$allowed" ]; then echo "commit check: CHECK_COMMIT_IDENTITY not set, the identity rule is skipped"; fi
  if ! git -C "$dir" rev-parse --verify -q "$head^{commit}" >/dev/null; then
    echo "commit check: head '$head' not found" >&2; return 1
  fi
  while IFS= read -r hash; do
    [ -n "$hash" ] || continue
    an=$(git -C "$dir" log -1 --format=%an "$hash"); ae=$(git -C "$dir" log -1 --format=%ae "$hash")
    cn=$(git -C "$dir" log -1 --format=%cn "$hash"); ce=$(git -C "$dir" log -1 --format=%ce "$hash")
    if [ -n "$allowed" ]; then
      printf '%s\n' "$allowed" | grep -qxF "$an <$ae>" || { echo "commit $hash: author '$an <$ae>' is not the allowed identity" >&2; status=1; }
      printf '%s\n' "$allowed" | grep -qxF "$cn <$ce>" || { echo "commit $hash: committer '$cn <$ce>' is not the allowed identity" >&2; status=1; }
    fi
    msg=$(git -C "$dir" log -1 --format=%B "$hash")
    # A co-author is a contributor too: with an allowed identity set, only that identity may be named.
    if [ -n "$allowed" ]; then
      while IFS= read -r line; do
        who=$(printf '%s' "${line#*:}" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
        printf '%s\n' "$allowed" | grep -qxF "$who" || { echo "commit $hash: co-author '$who' is not the allowed identity" >&2; status=1; }
      done < <(printf '%s\n' "$msg" | grep -iE '^co-authored-by:' || true)
    fi
    who_scrub="$an <$ae>
$cn <$ce>"
    scrub=$msg
    # The allowed identity itself may hold a forbidden word (a bot's name): it is not searched.
    while IFS= read -r line; do
      if [ -n "$line" ]; then scrub=${scrub//"$line"/}; who_scrub=${who_scrub//"$line"/}; fi
    done <<< "$allowed"
    if printf '%s\n' "$scrub" | grep -qiE "$names" || printf '%s\n' "$who_scrub" | grep -qiE "$identity_names"; then
      echo "commit $hash: an agent name or an internal id appears in its identity or message" >&2; status=1
    fi
  done < <(git -C "$dir" rev-list "$base..$head")
  return $status
}

self_test() {
  local tmp ok='Test Bot <bot@users.noreply.example.test>' result=0
  unset CHECK_COMMIT_HEAD # the cases below choose it themselves
  tmp=$(mktemp -d "${TMPDIR:-.}/commits-selftest.XXXXXX")
  trap 'rm -rf "$tmp"' RETURN
  git -C "$tmp" init -q -b main
  commit() { # name email message
    GIT_AUTHOR_NAME=$1 GIT_AUTHOR_EMAIL=$2 GIT_COMMITTER_NAME=$1 GIT_COMMITTER_EMAIL=$2 \
      git -C "$tmp" commit -q --allow-empty -m "$3"
  }
  commit "Test Bot" "bot@users.noreply.example.test" "base"
  git -C "$tmp" checkout -q -b work
  expect() { # label want(0|1) env-identity
    local rc=0
    (cd "$tmp" && CHECK_COMMIT_IDENTITY=$3 check_range "$tmp" main) >/dev/null 2>&1 || rc=$?
    if [ "$rc" -ne "$2" ]; then echo "commit check self-test: $1 (exit $rc, wanted $2)" >&2; result=1; fi
  }
  commit "Test Bot" "bot@users.noreply.example.test" "fine"
  expect "the allowed identity passes" 0 "$ok"
  commit "Test Bot" "bot@users.noreply.example.test" "with a trailer

Co-authored-by: Test Bot <bot@users.noreply.example.test>"
  expect "a co-author that is the allowed identity passes" 0 "$ok"
  commit "Test Bot" "bot@users.noreply.example.test" "with a bad trailer

Co-authored-by: Someone Named Openbot <x@users.noreply.example.test>"
  expect "a co-author that is not the allowed identity fails" 1 "$ok"
  expect "a co-author naming an agent fails without an identity too" 1 ""
  git -C "$tmp" reset -q --hard HEAD~1
  commit "Test Bot" "bot@users.noreply.example.test" "with a human trailer

Co-authored-by: Some Person <p@users.noreply.example.test>"
  expect "any other co-author fails when an identity is required" 1 "$ok"
  git -C "$tmp" reset -q --hard HEAD~2
  expect "no identity set: only the name rule" 0 ""
  expect "several identities, one matches" 0 "Other <o@users.noreply.example.test>;$ok"
  expect "spaces around the separator are ignored" 0 "Other <o@users.noreply.example.test> ;  $ok  "
  expect "the matching identity may come first" 0 "$ok; Other <o@users.noreply.example.test>"
  commit "Somebody Else" "else@users.noreply.example.test" "wrong author"
  expect "another author fails" 1 "$ok"
  expect "another author passes when no identity is required" 0 ""
  git -C "$tmp" reset -q --hard HEAD~1
  GIT_AUTHOR_NAME="Test Bot" GIT_AUTHOR_EMAIL="bot@users.noreply.example.test" GIT_COMMITTER_NAME="Committer" GIT_COMMITTER_EMAIL="c@users.noreply.example.test" \
    git -C "$tmp" commit -q --allow-empty -m "wrong committer"
  expect "another committer fails" 1 "$ok"
  git -C "$tmp" reset -q --hard HEAD~1
  commit "Test Bot" "bot@users.noreply.example.test" "written by Lucien"
  expect "an agent name in the message fails" 1 "$ok"
  expect "an agent name in the message fails without an identity too" 1 ""
  git -C "$tmp" reset -q --hard HEAD~1
  commit "Alexandre Brun-Giglio" "m@users.noreply.example.test" "by the maintainer"
  expect "the maintainer's own name as author passes when no identity is required" 0 ""
  git -C "$tmp" reset -q --hard HEAD~1
  commit "Test Bot" "bot@users.noreply.example.test" "asked by Alexandre"
  expect "the maintainer's name in a message still fails" 1 ""
  git -C "$tmp" reset -q --hard HEAD~1
  commit "Natsu" "n@users.noreply.example.test" "named author"
  expect "an agent name as author fails" 1 ""
  git -C "$tmp" reset -q --hard HEAD~1
  commit "Test Bot" "bot@users.noreply.example.test" "agent-0123abcd is an id"
  expect "an internal id fails" 1 "$ok"
  git -C "$tmp" reset -q --hard HEAD~1
  # The allowed identity may itself hold a forbidden word.
  git -C "$tmp" reset -q --hard main
  commit "openbotgit[bot]" "1+openbotgit[bot]@users.noreply.example.test" "by the bot"
  expect "a bot named like an agent is fine when it is the allowed identity" 0 "openbotgit[bot] <1+openbotgit[bot]@users.noreply.example.test>"
  expect "the same bot is refused when it is not the allowed identity" 1 "$ok"
  git -C "$tmp" reset -q --hard main
  commit "Test Bot" "bot@users.noreply.example.test" "the branch"
  local branch_head; branch_head=$(git -C "$tmp" rev-parse HEAD)
  commit "openbotgit[bot]" "1+openbotgit[bot]@users.noreply.example.test" "a merge made only for the test run"
  expect "a commit above the named head is checked without CHECK_COMMIT_HEAD" 1 ""
  CHECK_COMMIT_HEAD=$branch_head expect "and left alone when the head is named" 0 ""
  CHECK_COMMIT_HEAD=no-such-commit expect "an unknown head fails" 1 ""
  local rc=0
  CHECK_COMMIT_IDENTITY=$ok check_range "$tmp" no-such-base >/dev/null 2>&1 || rc=$?
  if [ "$rc" -ne 0 ]; then echo "commit check self-test: a missing base must be skipped (exit $rc)" >&2; result=1; fi
  if [ $result -eq 0 ]; then echo "commit check self-test: every case behaves"; fi
  return $result
}

if [ "${1:-}" = "--self-test" ]; then self_test; exit $?; fi
cd "$here/.."
check_range . "${CHECK_COMMIT_BASE:-origin/main}" && echo "commit check: ok"
