#!/usr/bin/env bash
# Checks that what this repository copies from the reference is what the
# reference has: the corpus, the golden cases, the specification and the
# examples.
#
#   scripts/check-fixtures.sh
#
# Set LASK_REFERENCE to a checkout of the reference to use that instead
# of cloning it.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/reference.sh

reference=$(reference_sources)
failed=0
same() {
  if ! diff -r "$reference/$1" "$2"; then
    echo "differs from the reference: $2" >&2
    failed=1
  fi
}

same test/unit/corpus tests/fixtures/corpus
same test/e2e/golden tests/fixtures/golden
same main.lask tests/fixtures/project/main.lask
same tasks/test.lask tests/fixtures/project/tasks/test.lask
same doc/spec.md doc/spec.md

pinned=$(git -C "$reference" rev-parse "HEAD:example")
here=$(git -C example rev-parse HEAD)
if [[ $here != "$pinned" ]]; then
  echo "example is at $here, and the reference pins $pinned" >&2
  failed=1
fi

modules=$(find tests/fixtures/corpus -name '*.lask' | wc -l | tr -d ' ')
cases=$(find tests/fixtures/golden -name args | wc -l | tr -d ' ')
if [[ $modules != 444 || $cases != 26 ]]; then
  echo "expected 444 modules and 26 golden cases, found $modules and $cases" >&2
  failed=1
fi
[[ $failed == 0 ]] && echo "the fixtures are those of the reference: $modules modules, $cases golden cases"
exit "$failed"
