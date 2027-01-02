#!/usr/bin/env bash
# Measures how long the reference and this repository take to build, one
# after the other (doc/build-time.md). It takes about half an hour, and
# the machine should have nothing else to do.
#
#   scripts/build-time.sh
#
# Not in the times: the compilers and Z3. Both start without any package,
# so the times have the downloads of the dependencies as well.
# `stack` has to be installed. Everything is under target/build-time,
# which is removed first.
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/reference.sh

tools/z3/build.sh
reference=$(cd "$(reference_sources)" && pwd)
here=$PWD
work=$here/target/build-time
rm -rf "$work"
mkdir -p "$work"

# Runs a command in a directory, and prints the seconds it took.
seconds() {
  local name=$1 dir=$2
  shift 2
  (cd "$dir" && TIMEFORMAT=%R && time "$@" >"$work/$name.log" 2>&1) 2>&1
}

# The sources of a commit alone, with the Z3 that is already built.
fresh() {
  git -c advice.detachedHead=false clone --quiet "$1" "$2"
  git -C "$2" submodule --quiet update --init
  cp -R .z3 "$2/.z3"
}
fresh "$reference" "$work/reference"
fresh "$here" "$work/this"

export STACK_ROOT=$work/stack-root
(
  cd "$work/reference"
  stack setup
) >"$work/reference-setup.log" 2>&1
echo "reference, release build from nothing: $(seconds reference "$work/reference" stack build) s"

export CARGO_HOME=$work/cargo-home
echo "this one, release build from nothing: $(seconds release "$work/this" cargo build --release --locked) s"

seconds debug "$work/this" cargo build --locked >/dev/null
changed=crates/lask-check/src/elaborate/infer.rs
line='^fn unify_or_fail('
grep -q "$line" "$work/this/$changed"
for i in 1 2 3; do
  # One more line in the body of a function that the type checker uses.
  awk -v line="$line" -v new="    std::hint::black_box($i);" \
    '{ print } $0 ~ substr(line, 1, length(line) - 1) { print new }' \
    "$work/this/$changed" >"$work/changed.rs"
  cp "$work/changed.rs" "$work/this/$changed"
  echo "this one, debug build after a change of $changed: $(seconds "debug-$i" "$work/this" cargo build --locked) s"
done
