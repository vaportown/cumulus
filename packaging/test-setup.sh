#!/usr/bin/env bash
# Use local files for both GitHub responses and release downloads.
set -euo pipefail
packaging=$(cd "$(dirname "$0")" && pwd)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
mkdir "$stage/bin" "$stage/assets" "$stage/action files" "$stage/runner temp"
cp "$(dirname "$0")"/{pin-release,setup}.sh "$stage/action files"
cd "$stage"
export RUNNER_TEMP="$PWD/runner temp" GITHUB_PATH="$PWD/path" GITHUB_OUTPUT="$PWD/output"
export GH_REPO=other/repository GH_HOST=example.invalid CUMULUS_VERSION=untrusted
unset GH_TOKEN GITHUB_TOKEN
: > path
: > output

for target in aarch64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-{gnu,musl}; do
  {
    printf '#!/bin/bash\n# %s\n' "$target"
    cat <<'BINARY'
[[ $# == 1 && $1 == --version ]] || exit 1
touch executed
echo "${PRINT_VERSION:-1.2.3}"
BINARY
  } > "assets/cumulus-$target"
done
(cd assets && sha256sum cumulus-* > SHA256SUMS && sha256sum SHA256SUMS cumulus-*) |
  jq -Rn '[inputs | split("  ") | {name: .[1], digest: ("sha256:" + .[0])}]' > assets.json

cat > bin/gh <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
[[ $GH_HOST == github.com && $GH_REPO == vaportown/cumulus ]] || exit 1
object=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
commit=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
case "$1 $2" in
  "release view")
    [[ $3 == v1.2.3 ]] || exit 1
    jq --argjson immutable "${IMMUTABLE:-true}" '
      {tagName:"v1.2.3",isDraft:false,isPrerelease:false,isImmutable:$immutable,assets:.}' assets.json ;;
  "release verify")
    [[ $3 == v1.2.3 && $4 == --format && $5 == json && -z ${NO_SIGNATURE:-} ]] || exit 1
    jq --arg object "${SIGNED_OBJECT:-$object}" --arg skip "${OMIT:-}" --arg change "${CHANGE:-}" '
      {verificationResult:{statement:{
        predicate:{repository:"vaportown/cumulus",tag:"v1.2.3"},
        subject:([{uri:"pkg:github/vaportown/cumulus@v1.2.3",digest:{sha1:$object}}] +
          [.[] | select(.name != $skip) |
           {name,digest:{sha256:(if .name == $change then ("0"*64) else .digest[7:] end)}}])
      }}}' assets.json ;;
  "api repos/vaportown/cumulus/git/ref/tags/v1.2.3")
    jq -n --arg type "${TYPE:-tag}" --arg object "$object" '
      {ref:"refs/tags/v1.2.3",object:{type:$type,sha:$object}}' ;;
  "api repos/vaportown/cumulus/git/tags/$object")
    jq -n --arg sha "$object" --arg commit "$commit" '
      {sha:$sha,tag:"v1.2.3",object:{type:"commit",sha:$commit}}' ;;
  "api repos/vaportown/cumulus/compare/"*...main) echo "${STATUS:-identical}" ;;
  *) exit 1 ;;
esac
FAKE
cat > bin/uname <<'FAKE'
#!/usr/bin/env bash
case $1 in
  -s) echo "${HOST_OS:-Linux}" ;;
  -m) echo "${HOST_CPU:-x86_64}" ;;
  *) exit 1 ;;
esac
FAKE
cat > bin/curl <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
touch downloaded
[[ $1 == --disable && " $* " == *" --proto =https --proto-redir =https "* ]] || exit 1
while [[ $1 != --output ]]; do shift; done
[[ $3 == -- && $4 == "https://github.com/vaportown/cumulus/releases/download/v1.2.3/cumulus-$TARGET" ]] || exit 1
cp "assets/cumulus-$TARGET" "$2"
if [[ -n ${CORRUPT:-} ]]; then echo "# different bytes" >> "$2"; fi
FAKE
cat > bin/chmod <<'FAKE'
#!/usr/bin/env bash
touch changed-mode
exec /bin/chmod "$@"
FAKE
chmod +x bin/*
export PATH="$PWD/bin:$PATH"
pin="action files/pin-release.sh"
setup="action files/setup.sh"
manifest="action files/release-digests.txt"
TYPE=commit bash "$pin" v1.2.3
grep -qx 'commit aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' "$manifest"
bash "$pin" v1.2.3
cp "$manifest" original
reject_pin() {
  if bash "$pin" v1.2.3 > /dev/null 2>&1; then echo "Accepted $1" >&2; exit 1; fi
  cmp original "$manifest"
}
IMMUTABLE=false reject_pin "a mutable release"
NO_SIGNATURE=yes reject_pin "a missing signature"
SIGNED_OBJECT=bad reject_pin "a different signed tag"
OMIT=SHA256SUMS reject_pin "an unsigned checksum list"
CHANGE=cumulus-x86_64-unknown-linux-gnu reject_pin "an unsigned GNU digest"
STATUS=diverged reject_pin "a commit outside main"

export TARGET=x86_64-unknown-linux-musl
reject_setup() {
  if /bin/bash "$setup" >/dev/null 2>&1; then echo "Installed $1" >&2; exit 1; fi
  [[ ! -s path && ! -s output && -z $(ls -A "$RUNNER_TEMP") ]] || exit 1
}
GITHUB_OUTPUT=$GITHUB_PATH reject_setup "shared output and path files"
HOST_CPU=riscv64 reject_setup "unsupported CPU"
HOST_OS=Darwin reject_setup "unsupported Mac"
echo "commit duplicate" >> "$manifest"
reject_setup "an extra field"
sed 's/^tag v/tag ..\//' original > "$manifest"
reject_setup "an invalid tag"
sed 's/^commit .*/commit invalid/' original > "$manifest"
reject_setup "an invalid commit"
sed 's/^SHA256SUMS .*/SHA256SUMS invalid/' original > "$manifest"
reject_setup "a malformed digest for a different asset"
cp original "$manifest"
printf '\000' >> "$manifest"
reject_setup "NUL in manifest"
cp original "$manifest"
[[ ! -e downloaded ]] || exit 1
CORRUPT=yes reject_setup "a digest mismatch"
[[ -e downloaded && ! -e changed-mode && ! -e executed ]] || exit 1
PRINT_VERSION=1.2.4 reject_setup "the wrong version"
[[ -e changed-mode && -e executed ]] || exit 1

cat > expected <<'OUTPUT'
commit=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
tag=v1.2.3
version=1.2.3
OUTPUT
install_target() {
  # Read the README as data. Compare both installers with the signed asset names.
  grep -Fq "$1-$2) asset=cumulus-$3 ;;" "$packaging/../README.md"
  grep -q "^cumulus-$3 " "$packaging/release-digests.txt"
  : > path
  : > output
  HOST_OS=$1 HOST_CPU=$2 TARGET=$3 /bin/bash "$setup"
  cmp expected output
  directory=$(cat path)
  [[ $directory == "$RUNNER_TEMP"/cumulus.* && -x $directory/cumulus ]] || exit 1
  cmp "$directory/cumulus" "assets/cumulus-$3"
}
install_target Linux x86_64 x86_64-unknown-linux-musl
install_target Linux aarch64 aarch64-unknown-linux-musl
install_target Darwin arm64 aarch64-apple-darwin
echo "Verified the installer for three targets and rejected invalid releases and downloads."
