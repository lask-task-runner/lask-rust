#!/usr/bin/env bash
# Checks that every test of the reference has its counterpart here, and
# that the counterpart ran and passed.
#
#   scripts/check-parity.sh [LOG]
#
# tests/parity.tsv has a row for each test of the reference: its suite
# (unit, e2e or doctest), its name, and the test here that checks the
# same, as TARGET::NAME. Tests of the Haskell EDSL, which this
# implementation does not have, say `edsl` instead.
#
# LOG is the output of `cargo test --workspace --no-fail-fast`, which is
# run when it is not given.
set -euo pipefail
cd "$(dirname "$0")/.."

log=${1:-}
if [[ -z $log ]]; then
  log=target/parity.log
  mkdir -p target
  cargo test --workspace --no-fail-fast >"$log" 2>&1 || true
fi

awk -F '\t' '
  # The log: which target runs, and how each of its tests ended.
  FNR == NR {
    gsub(/\033\[[0-9;]*m/, "")
    if (match($0, /^ +Running .*\(.*\)$/)) {
      target = $0
      sub(/\)$/, "", target)
      sub(/.*\//, "", target)
      sub(/-[0-9a-f]+$/, "", target)
    } else if ($0 ~ /^ +Doc-tests /) {
      target = "doc"
    } else if ($0 ~ /^test .* \.\.\. /) {
      outcome = $0
      sub(/.* \.\.\. /, "", outcome)
      name = $0
      sub(/^test /, "", name)
      sub(/ +\.\.\. [^.]*$/, "", name)
      if (target == "doc") {
        # crates/x/src/y.rs - item::path (line N)
        sub(/ \(line [0-9]+\).*$/, "", name)
        sub(/^.* - /, "", name)
      }
      name = target "::" name
      if (!(name in ended) || ended[name] == "ok") ended[name] = outcome
      ran++
      if (outcome != "ok") { print "not ok here: " name " (" outcome ")"; bad++ }
    }
    next
  }
  /^#/ || /^$/ { next }
  NF != 3 { print "line " FNR " has " NF " fields, not 3"; bad++; next }
  {
    rows[$1]++
    if ($3 == "edsl") {
      edsl++
      if ($2 !~ /^Language\.Lask\.Embed|EDSL|edsl/) { print "left out, and no test of the EDSL: " $2; bad++ }
    } else if (!($3 in ended)) {
      print "has no counterpart that ran: " $1 ": " $2 " -> " $3
      bad++
    } else if (ended[$3] != "ok") {
      print "its counterpart did not pass: " $1 ": " $2 " -> " $3
      bad++
    } else {
      met++
    }
  }
  END {
    expected["unit"] = 3640; expected["e2e"] = 749; expected["doctest"] = 187
    for (suite in expected)
      if (rows[suite] + 0 != expected[suite]) {
        print suite ": " rows[suite] + 0 " rows, and the reference has " expected[suite] " tests"
        bad++
      }
    print met + 0 " tests of the reference are met here, " edsl + 0 " are of the EDSL; " ran + 0 " tests ran"
    exit bad > 0
  }
' "$log" tests/parity.tsv
