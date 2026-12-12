#!/usr/bin/env bash
# Exercise the publisher with a local release store and no GitHub credentials.
set -euo pipefail
publisher="$PWD/packaging/release.sh"
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
cd "$stage"
mkdir dist
export PATH="$stage:$PATH"
export GITHUB_REPOSITORY=vaportown/cumulus GITHUB_REF_NAME=v0.2.0 GITHUB_REF_TYPE=tag
export GITHUB_SHA=1234567890abcdef1234567890abcdef12345678
unset GH_TOKEN GITHUB_TOKEN
cat > git <<'FAKE'
#!/usr/bin/env bash
echo "$GITHUB_SHA"
FAKE
cat > gh <<'FAKE'
#!/usr/bin/env bash
set -euo pipefail
case "$1 $2" in
  "api "*/git/ref/tags/*) echo "${TAG_OBJECT:-$GITHUB_SHA}" ;;
  "api "*/commits/refs/tags/*) echo "${TAG_COMMIT:-$GITHUB_SHA}" ;;
  "api "*/compare/*) echo "${STATUS:-identical}" ;;
  "api "*/releases\?*)
    [[ -z ${LOOKUP_ERROR:-} ]] || exit 1
    if [[ -e release ]]; then echo 1; fi ;;
  "release create")
    [[ ! -e release ]] || exit 1
    echo '{"tagName":"v0.2.0","assets":[],"isDraft":true,"isPrerelease":false,"isImmutable":false}' > release ;;
  "release view") cat release ;;
  "release upload")
    jq -e --arg name "$4" '.isDraft and all(.assets[]; .name != $name)' release >/dev/null
    [[ $4 != "${INTERRUPT:-}" ]] || exit 1
    digest=sha256:$(sha256sum "$4" | cut -d' ' -f1)
    jq --arg digest "$digest" --arg name "$4" '.assets += [{$name,$digest}]' release > next
    mv next release ;;
  "release edit")
    [[ $4 == --draft=false ]] || exit 1
    jq -e '.isDraft and (.assets | length == 5)' release >/dev/null
    jq '.isDraft = false | .isImmutable = true' release > next
    mv next release ;;
  "release verify")
    jq -e '.isImmutable' release >/dev/null
    jq --arg object "${SIGNED_OBJECT:-${TAG_OBJECT:-$GITHUB_SHA}}" --arg skip "${UNSIGNED:-}" '
      {verificationResult: {statement: {
        predicate: {repository: "vaportown/cumulus", tag: .tagName},
        subject: ([{uri: "pkg:github/vaportown/cumulus@v0.2.0", digest: {sha1: $object}}] +
          [.assets[] | select(.name != $skip) | {name, digest: {sha256: .digest[7:]}}])
      }}}' release ;;
  *) echo "Unexpected gh command" >&2; exit 1 ;;
esac
FAKE
chmod +x gh git
reject() {
  if bash "$publisher" > /dev/null 2>&1; then
    echo "Publisher accepted $1" >&2
    exit 1
  fi
}
reject "missing binaries"
for target in aarch64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-{gnu,musl}; do
  echo "$target" > "dist/cumulus-$target"
done
STATUS=diverged reject "a commit outside main"
TAG_COMMIT=bad reject "a moved tag"
LOOKUP_ERROR=yes reject "a failed lookup"
[[ ! -e dist/release ]] || exit 1
INTERRUPT=SHA256SUMS reject "an interrupted upload"
jq -e '.isDraft and (.assets | length == 4)' dist/release >/dev/null
cp dist/cumulus-aarch64-apple-darwin original
echo different > dist/cumulus-aarch64-apple-darwin
reject "a changed draft asset"
mv original dist/cumulus-aarch64-apple-darwin
STATUS=ahead bash "$publisher"
TAG_OBJECT=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bash "$publisher" # Annotated tag
UNSIGNED=SHA256SUMS reject "an unverified manifest"
SIGNED_OBJECT=bad reject "a signature from a different tag object"
echo different > dist/cumulus-aarch64-apple-darwin
reject "a changed published asset"
