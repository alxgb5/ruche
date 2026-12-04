#!/usr/bin/env bash
# What the release workflows do, here so that it can be read and tested outside them
# (docs/releasing.md). Nothing here creates a tag, a branch or a release.
#
#   release.sh version                    the version of Cargo.toml
#   release.sh check-tag <tag>            the tag is the version, on main, and has its notes
#   release.sh check-environment          stdin: the JSON of the `release` environment; it must wait
#                                         for a reviewer
#   release.sh notes <version>            the text of the release, taken from CHANGELOG.md
#   release.sh binary <outdir>            the static x86-64 binary, its archive and SHA256SUMS
#   release.sh images <name> [--push]     the two container images of the version
#   release.sh newest-patch <version>     stdin: published tags; succeeds when none of the same minor
#                                         is newer
#   release.sh --self-test
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
TARGET=x86_64-unknown-linux-musl

die() { echo "release: $*" >&2; exit 1; }

version() { sed -n 's/^version = "\(.*\)"$/\1/p' "${CARGO_TOML:-$here/../Cargo.toml}" | head -n 1; }

valid_version() { [[ "$1" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]]; }

# A release candidate takes what is under "Unreleased"; a release needs a section of its own.
notes() { # version
  local file=${CHANGELOG:-$here/../CHANGELOG.md} head text
  valid_version "$1" || die "not a version: $1"
  head=$1
  if [[ "$1" == *-rc.* ]] && ! grep -qF "## [$1]" "$file"; then head=Unreleased; fi
  text=$(awk -v head="## [$head]" '
    index($0, "## [") == 1 { inside = (index($0, head) == 1); next }
    /^\[[^]]*\]: / { next }
    inside { print }' "$file" | sed -e '/./,$!d')
  [ -n "$text" ] || die "CHANGELOG.md has nothing under [$head]"
  printf '%s\n' "$text"
}

check_tag() { # tag
  local tag=$1 v
  v=$(version)
  valid_version "$v" || die "Cargo.toml holds '$v': a release is X.Y.Z or X.Y.Z-rc.N"
  [ "$tag" = "v$v" ] || die "the tag $tag is not the version of Cargo.toml ($v)"
  git merge-base --is-ancestor HEAD "${RELEASE_BRANCH_REF:-origin/main}" \
    || die "the tagged commit is not on main"
  notes "$v" > /dev/null
}

check_environment() { # stdin: JSON
  python3 -I -c '
import json, sys
try:
    rules = json.load(sys.stdin).get("protection_rules", [])
except (ValueError, AttributeError):
    rules = []
ok = any(r.get("type") == "required_reviewers" and r.get("reviewers") for r in rules)
sys.exit(0 if ok else 1)' || die "the environment 'release' must exist and require a reviewer (docs/releasing.md)"
}

binary() { # outdir
  local out=$1 v name stage
  v=$(version)
  cd "$here/.."
  cargo build --release --locked --target "$TARGET"
  local bin=target/$TARGET/release/ruche
  ldd "$bin" 2>&1 | grep -qE 'statically linked|not a dynamic executable' || die "$bin is not static"
  "$bin" generate-key > /dev/null 2>&1 || die "$bin does not run"
  name=ruche-$v-$TARGET
  stage=$out/$name
  mkdir -p "$stage"
  cp "$bin" LICENSE README.md CHANGELOG.md .env.example "$stage/"
  tar -C "$out" --owner=0 --group=0 --sort=name -czf "$out/$name.tar.gz" "$name"
  rm -rf "$stage"
  (cd "$out" && sha256sum "$name.tar.gz" > SHA256SUMS)
}

# X.Y.Z and X.Y.Z-ci. With --push, writes their digests to GITHUB_OUTPUT.
# A job in the image, sandboxed behind pasta exactly as the compose file runs it: not root, without
# any capability, and an archive made by another user unpacks (what actions/setup-node does). Needs a
# host that lets the container create user namespaces, and /dev/net/tun.
try_job() ( # image
  dir=$(mktemp -d)
  compose=(docker compose -p ruche-job-check -f docker-compose.yml)
  trap '"${compose[@]}" down -v > /dev/null 2>&1; rm -rf "$dir"' EXIT
  # A stand-in for the runner (the image holds none): only its directory has to hold something.
  mkdir "$dir/bin" && touch "$dir/bin/Runner.Listener" && chmod -R a+rX "$dir"
  docker tag "$1" ruche:local
  out=$("${compose[@]}" run --rm --no-deps -T -v "$dir:/opt/ruche/runner:ro" ruche sandbox-exec /bin/sh -c '
    set -eu
    cd "$TMPDIR"
    echo "job uid=$(id -u) gid=$(id -g)"
    grep -E "^Cap(Prm|Eff):" /proc/self/status
    mkdir in out && touch in/file
    tar --numeric-owner --owner=1001 --group=1001 -cf t.tar -C in file
    tar -xf t.tar -C out
    [ "$(id -u)" != 0 ]
    [ "$(grep -cE "^Cap(Prm|Eff):[[:space:]]*0+$" /proc/self/status)" = 2 ]
    echo job-ok' 2>&1) || { printf '%s\n' "$out" >&2; die "a job in the image does not behave"; }
  printf '%s\n' "$out"
  grep -qx job-ok <<< "$out" || die "the job check did not run to its end"
)

images() { # name [--push]
  local name=$1 push=${2:-} v variant tools tag digest
  v=$(version)
  cd "$here/.."
  for variant in "" -ci; do
    tools=false; [ -z "$variant" ] || tools=true
    tag=$name:$v$variant
    docker build --build-arg CI_TOOLS=$tools \
      --label "org.opencontainers.image.source=${GITHUB_SERVER_URL:?}/${GITHUB_REPOSITORY:?}" \
      --label "org.opencontainers.image.version=$v$variant" \
      --label "org.opencontainers.image.revision=$(git rev-parse HEAD)" -t "$tag" .
    docker run --rm "$tag" generate-key > /dev/null
    docker run --rm --entrypoint sh "$tag" -c 'command -v bwrap && command -v pasta' > /dev/null
    if [ -n "$variant" ]; then
      docker run --rm --entrypoint sh "$tag" -c 'command -v make && command -v g++' > /dev/null
    else
      try_job "$tag"
    fi
    if [ "$push" = "--push" ]; then
      docker push "$tag"
      digest=$(docker inspect --format '{{index .RepoDigests 0}}' "$tag")
      echo "digest${variant//-/_}=${digest#*@}" >> "${GITHUB_OUTPUT:?}"
    fi
  done
}

newest_patch() { # version; stdin: tags
  local v=$1 minor top
  valid_version "$v" && [[ "$v" != *-* ]] || die "not a released version: $v"
  minor=${v%.*}
  top=$({ echo "v$v"; cat; } | grep -E "^v${minor//./\\.}\.[0-9]+$" | sed 's/^v//' | sort -t. -k3,3n | tail -n 1)
  [ "$top" = "$v" ]
}

self_test() {
  local tmp result=0
  tmp=$(mktemp -d "${TMPDIR:-.}/release-selftest.XXXXXX")
  trap 'rm -rf "$tmp"' RETURN
  expect() { # label want(0|1) command...
    local label=$1 want=$2 rc=0; shift 2
    ( "$@" ) > /dev/null 2>&1 || rc=1
    if [ "$rc" -ne "$want" ]; then echo "release self-test: $label (exit $rc, wanted $want)" >&2; result=1; fi
  }
  printf '[package]\nname = "x"\nversion = "1.2.0"\n' > "$tmp/Cargo.toml"
  printf '# Changelog\n\n## [Unreleased]\n\n- coming\n\n## [1.2.0] - 2000-01-01\n\n- done\n\n## [1.1.0]\n\n- old\n\n[1.2.0]: link\n' > "$tmp/CHANGELOG.md"
  local -x CARGO_TOML=$tmp/Cargo.toml CHANGELOG=$tmp/CHANGELOG.md
  [ "$(version)" = 1.2.0 ] || { echo "release self-test: version" >&2; result=1; }
  [ "$(notes 1.2.0)" = "- done" ] || { echo "release self-test: notes of a release" >&2; result=1; }
  [ "$(notes 1.3.0-rc.1)" = "- coming" ] || { echo "release self-test: notes of a candidate" >&2; result=1; }
  expect "a release without its section fails" 1 notes 1.3.0
  git -C "$tmp" init -q -b main
  local -x GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@users.noreply.github.com
  local -x GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@users.noreply.github.com
  git -C "$tmp" commit -q --allow-empty -m on-main
  git -C "$tmp" checkout -q -b side
  git -C "$tmp" commit -q --allow-empty -m aside
  in_repo() { cd "$tmp" && RELEASE_BRANCH_REF=main check_tag "$1"; }
  expect "a tag on a commit that is not on main fails" 1 in_repo v1.2.0
  git -C "$tmp" checkout -q main
  expect "the tag of the version on main passes" 0 in_repo v1.2.0
  expect "another tag fails" 1 in_repo v1.2.1
  expect "a tag without v fails" 1 in_repo 1.2.0
  printf '[package]\nversion = "1.3.0-dev"\n' > "$tmp/Cargo.toml"
  expect "a development version cannot be released" 1 in_repo v1.3.0-dev
  env_is() { printf '%s' "$1" | check_environment; }
  expect "an environment with a reviewer passes" 0 env_is '{"protection_rules":[{"type":"required_reviewers","reviewers":[{"type":"User"}]}]}'
  expect "an environment without a rule fails" 1 env_is '{"protection_rules":[]}'
  expect "an environment with another rule only fails" 1 env_is '{"protection_rules":[{"type":"wait_timer"}]}'
  expect "a missing environment fails" 1 env_is '{"message":"Not Found"}'
  expect "no answer fails" 1 env_is ''
  newer() { printf '%s\n' "$2" | newest_patch "$1"; }
  expect "the first patch of a minor" 0 newer 0.2.0 $'v0.1.0\nv0.1.9'
  expect "patch 10 is newer than patch 9" 0 newer 0.1.10 $'v0.1.9\nv0.1.2'
  expect "an older patch published late" 1 newer 0.1.1 $'v0.1.2\nv0.1.0'
  expect "a candidate never moves a tag" 1 newer 0.1.1-rc.1 ''
  [ $result -eq 0 ] && echo "release self-test: every case behaves"
  return $result
}

case "${1:-}" in
  version) version ;;
  check-tag) check_tag "${2:?tag}" ;;
  check-environment) check_environment ;;
  notes) notes "${2:?version}" ;;
  binary) mkdir -p "${2:?outdir}"; binary "$(cd "$2" && pwd)" ;;
  images) images "${2:?image name}" "${3:-}" ;;
  newest-patch) newest_patch "${2:?version}" ;;
  --self-test) self_test ;;
  *) die "unknown command: ${1:-}" ;;
esac
