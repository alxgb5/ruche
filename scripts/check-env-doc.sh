#!/usr/bin/env bash
# The RUCHE_* names read by the source, listed in .env.example and described in SPEC.md must be the same.
# Names starting with RUCHE_TEST_ are for tests only: documented in .env.example, never read by the binary.
set -euo pipefail
names() { grep -ohE 'RUCHE_[A-Z0-9_]*[A-Z0-9]' "$@" | grep -vE '^RUCHE_TEST(_|$)' | sort -u; }

src=$(find src -type f -name '*.rs' ! -name 'tests.rs' ! -name 'testutil.rs' | sort)
# shellcheck disable=SC2086
from_src=$(names $src)
from_env=$(grep -E '^RUCHE_[A-Z0-9_]+=' .env.example | cut -d= -f1 | grep -v '^RUCHE_TEST_' | sort -u)
from_spec=$(names SPEC.md)

status=0
diff_report() { # label-a label-b text-a text-b
  local only_a only_b
  only_a=$(comm -23 <(printf '%s\n' "$3") <(printf '%s\n' "$4"))
  only_b=$(comm -13 <(printf '%s\n' "$3") <(printf '%s\n' "$4"))
  if [ -n "$only_a" ]; then printf 'in %s but not in %s:\n%s\n' "$1" "$2" "$only_a" >&2; status=1; fi
  if [ -n "$only_b" ]; then printf 'in %s but not in %s:\n%s\n' "$2" "$1" "$only_b" >&2; status=1; fi
}
diff_report "source" ".env.example" "$from_src" "$from_env"
diff_report "SPEC.md" ".env.example" "$from_spec" "$from_env"
if [ $status -eq 0 ]; then echo "env doc check: ok ($(printf '%s\n' "$from_env" | wc -l) variables)"; fi
exit $status
