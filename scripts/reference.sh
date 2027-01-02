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

# Prints the path of the reference's binary for this machine, downloaded
# once from its release.
reference_binary() {
  local name sha256 dir=target/reference/binary
  case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) name=macos-arm64 sha256=e4ccd17646b26a4870a4c4edcdf51114563fc2a7f16a56b4f52e1bf334424f81 ;;
    Darwin-x86_64) name=macos-amd64 sha256=f9c64f8ac5af6b6d8ceda04f10f1a163e7521374d6ef97fa8eea5846e0ed7689 ;;
    Linux-aarch64) name=linux-arm64 sha256=01c99d60ae4dc969a2d99126e33181b43b9b06f63110839cc078e93b4af9db1f ;;
    Linux-x86_64) name=linux-amd64 sha256=32708c6a582ade192fd1af465d2f6f4a625fde59e65254c237e102a64283e7ed ;;
    *)
      echo "the reference has no binary for this machine: set LASK_REFERENCE_BINARY" >&2
      return 1
      ;;
  esac
  if [[ ! -x $dir/lask ]]; then
    mkdir -p "$dir"
    curl -fsSL -o "$dir/lask.tar.gz" \
      "https://github.com/lask-task-runner/lask/releases/download/$REFERENCE_TAG/lask-$REFERENCE_TAG-$name.tar.gz"
    if ! echo "$sha256  $dir/lask.tar.gz" | shasum -a 256 -c - >/dev/null; then
      echo "the release of the reference is not the expected one" >&2
      return 1
    fi
    tar -xzf "$dir/lask.tar.gz" -C "$dir" lask
  fi
  if ! "$dir/lask" version >/dev/null; then
    echo "the reference's binary does not run on this machine: set LASK_REFERENCE_BINARY to one that does" >&2
    return 1
  fi
  echo "$dir/lask"
}

# Prints the directory with the lask-module-* repositories, each at the
# commit that was its latest when 0.26.0 was released.
reference_modules() {
  local dir=target/reference/modules name commit
  while read -r name commit; do
    if [[ ! -d $dir/$name ]]; then
      git clone --quiet "https://github.com/lask-task-runner/$name" "$dir/$name" >&2
      git -C "$dir/$name" -c advice.detachedHead=false checkout --quiet "$commit"
    fi
    if [[ $(git -C "$dir/$name" rev-parse HEAD) != "$commit" ]]; then
      echo "$dir/$name is not at $commit" >&2
      return 1
    fi
  done <<'MODULES'
lask-module-access 8e21e09c4e9742d0223f1e40f3f9024f6cb4237e
lask-module-release 8a1ce3adb6d85af06d14cba15f20403e2baaff3a
lask-module-tools b9bd53b21821da69a1c84f7f7ddf142332473532
lask-module-types c9aabd5985199bf3543756849d63a81920f5a023
MODULES
  echo "$dir"
}
