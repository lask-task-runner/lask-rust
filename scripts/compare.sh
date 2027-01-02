#!/usr/bin/env bash
# Runs the reference's binary and that of this repository on the same
# input, and fails where the results differ: whether a program is accepted,
# the codes and places of errors, exit codes, values, JSON output, the lock
# file, and the commands given to the container engine.
#
#   scripts/compare.sh [FILTER]
#
# The input is the corpus, the golden projects, the examples except that of
# the EDSL, the examples of the specification, and the modules of
# lask-module-*. FILTER is a part of the names of those to compare.
#
# The reference's binary is the one of its release. Set
# LASK_REFERENCE_BINARY to use another. No container engine is needed: both
# call one that only writes down what it is asked. What is in
# DIFFERENCES.md is left out of the comparison, and nothing else is; see
# crates/lask-testing/examples/compare.rs.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/reference.sh

reference=${LASK_REFERENCE_BINARY:-$(reference_binary)}
modules=$(reference_modules)

cargo build --quiet --release -p lask
cargo build --quiet -p lask-testing --example compare
exec target/debug/examples/compare "$reference" target/release/lask target/compare "$modules" "$@"
