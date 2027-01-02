#!/bin/sh
# Checks the proofs in lean/, and that the access checks of lask-check
# decide as the model the proofs are about. Needs Lean, at the version of
# lean/lean-toolchain: `lake` on PATH (lean/README.md).
#
#     scripts/check-lean.sh [COUNT [SEED]]
set -eu
cd "$(dirname "$0")/.."

count=${1:-1000000}
seed=${2:-$(od -An -N4 -tu4 /dev/urandom | tr -d ' ')}

(cd lean && lake build --wfail)

# No proof left out, and no axiom but those of Lean itself.
axioms=$(cd lean && lake env lean Axioms.lean)
echo "$axioms"
if echo "$axioms" | grep -v 'depends on axioms: \[propext, Classical.choice, Quot.sound\]$'; then
    echo "a theorem rests on something else" >&2
    exit 1
fi

cargo build --release --locked -p lask-check --example within_cases
cases=target/within-cases.txt
target/release/examples/within_cases "$count" "$seed" > "$cases"
lean/.lake/build/bin/within-compare < "$cases"
rm "$cases"
