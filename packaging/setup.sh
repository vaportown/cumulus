#!/usr/bin/env bash
# The action commit pins both the installer and the release manifest.
set -euo pipefail
export LC_ALL=C
unset CDPATH
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }

[[ $# == 0 ]] || fail "This action takes no arguments"
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64) target=x86_64-unknown-linux-musl ;;
  Linux/aarch64 | Linux/arm64) target=aarch64-unknown-linux-musl ;;
  Darwin/arm64) target=aarch64-apple-darwin ;;
  *) fail "Cumulus needs Linux x86_64, Linux ARM64, or an Apple silicon Mac" ;;
esac
asset=cumulus-$target

# Read an exact sequence of fields. Never evaluate release data as shell code.
manifest="$(cd -P -- "$(dirname -- "$0")" && pwd)/release-digests.txt"
[[ -f $manifest && ! -L $manifest ]] || fail "Missing release manifest"
if IFS= read -r -d '' _ < "$manifest"; then fail "NUL in release manifest"; fi
field() {
  local line
  IFS= read -r line || fail "Missing manifest field $1"
  value=${line#"$1 "}
  [[ $line == "$1 $value" && $value =~ $2 ]] || fail "Invalid manifest field $1"
}
expected=
{
  field tag '^v[0-9]+\.[0-9]+\.[0-9]+$'
  tag=$value
  field tag-object '^[0-9a-f]{40}$'
  field commit '^[0-9a-f]{40}$'
  commit=$value
  for name in SHA256SUMS cumulus-aarch64-apple-darwin cumulus-aarch64-unknown-linux-musl \
              cumulus-x86_64-unknown-linux-gnu cumulus-x86_64-unknown-linux-musl; do
    field "$name" '^[0-9a-f]{64}$'
    if [[ $name == "$asset" ]]; then expected=$value; fi
  done
  if IFS= read -r extra || [[ -n $extra ]]; then fail "Unexpected manifest fields"; fi
} < "$manifest"
[[ -n $expected ]] || fail "Missing asset digest"

[[ ${RUNNER_TEMP:-} == /* && -d $RUNNER_TEMP && $RUNNER_TEMP != *:* &&
   ! $RUNNER_TEMP =~ [[:cntrl:]] ]] || fail "Expected an absolute runner temp directory"
for file in "${GITHUB_PATH:-}" "${GITHUB_OUTPUT:-}"; do
  [[ $file == /* && -f $file && ! -L $file && -w $file ]] || fail "Expected GitHub runner files"
done
[[ ! $GITHUB_PATH -ef $GITHUB_OUTPUT ]] || fail "Expected distinct GitHub runner files"

stage=$(mktemp -d "$RUNNER_TEMP/cumulus.XXXXXXXX")
binary=$stage/cumulus
trap 'rm -f -- "$binary"; rmdir -- "$stage"' EXIT
curl --disable --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
  --connect-timeout 15 --max-time 120 --retry 2 --output "$binary" -- \
  "https://github.com/vaportown/cumulus/releases/download/$tag/$asset"
[[ -s $binary && -f $binary && ! -L $binary && ! -x $binary ]] || fail "Invalid download"
if [[ $target == aarch64-apple-darwin ]]; then
  digest=$(shasum -a 256 < "$binary")
else
  digest=$(sha256sum < "$binary")
fi
[[ ${digest%% *} == "$expected" ]] || fail "SHA-256 mismatch for $asset"
chmod 700 "$binary"
version=$("$binary" --version)
[[ $version == "${tag#v}" ]] || fail "Cumulus version differs from the pinned tag"

printf 'commit=%s\ntag=%s\nversion=%s\n' "$commit" "$tag" "$version" >> "$GITHUB_OUTPUT"
printf '%s\n' "$stage" >> "$GITHUB_PATH"
trap - EXIT
