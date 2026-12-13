#!/usr/bin/env bash
# Run from the repository root on a machine matching the target architecture.
set -euo pipefail
target=${1:?target required}
version=$(cargo metadata --locked --no-deps --format-version 1 | jq -er '.packages[] | select(.name == "cumulus") | .version')
if [[ ${GITHUB_REF_TYPE:-} == tag && ${GITHUB_REF_NAME:-} != "v$version" ]]; then
  echo "The release tag must match v$version from Cargo.toml" >&2
  exit 1
fi

cargo build --locked --release --target "$target" --bin cumulus
mkdir -p dist
binary="dist/cumulus-$target"
install -m 755 "${CARGO_TARGET_DIR:-target}/$target/release/cumulus" "$binary"
if [[ $target == *-linux-musl ]]; then
  headers=$(readelf --program-headers --dynamic --wide "$binary")
  if [[ $headers == *INTERP* || $headers == *NEEDED* ]]; then
    echo "$binary depends on a dynamic loader or shared libraries" >&2
    exit 1
  fi
fi

# Git is needed for history comparisons. These commands must run without it
# or any other executable on PATH.
run_offline() { env -i PATH=/nonexistent "$binary" "$@"; }
[[ $(run_offline --version) == "$version" ]] || exit 1
run_offline demo --json | jq -e '
  length == 1 and .[0].status == "review" and
  ([.[0].occurrences[].path] | sort) == ["README.md", "install.md"]'
run_offline check
run_offline test
