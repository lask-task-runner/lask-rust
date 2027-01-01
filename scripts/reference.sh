# The reference implementation: what this repository is compared with.
# Sourced by the other scripts.

REFERENCE_TAG=v0.26.0
REFERENCE_COMMIT=60292dc57c2a89700b510894e1cfa5654fd9df9d

# Prints the directory of the reference's sources, cloned once.
reference_sources() {
  local dir=${LASK_REFERENCE:-target/reference/source}
  if [[ ! -e $dir/lask.cabal ]]; then
    git clone --quiet --depth 1 --branch "$REFERENCE_TAG" \
      -c advice.detachedHead=false \
      https://github.com/lask-task-runner/lask "$dir" >&2
  fi
  local commit
  commit=$(git -C "$dir" rev-parse HEAD)
  if [[ $commit != "$REFERENCE_COMMIT" ]]; then
    echo "$dir is at $commit, not at $REFERENCE_TAG ($REFERENCE_COMMIT)" >&2
    return 1
  fi
  echo "$dir"
}
