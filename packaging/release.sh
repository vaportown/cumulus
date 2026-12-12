#!/usr/bin/env bash
# Publish the four binaries tested in this run. A retry may fill gaps in a
# matching draft. It must never replace bytes or edit a published release.
set -euo pipefail
fail() { echo "$*" >&2; exit 1; }
export GH_REPO=vaportown/cumulus
tag=${GITHUB_REF_NAME:?release tag required}
[[ $GITHUB_REPOSITORY == "$GH_REPO" && $GITHUB_REF_TYPE == tag &&
   $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ && $GITHUB_SHA =~ ^[0-9a-f]{40}$ ]] ||
  fail "Expected a Cumulus version tag"

build=$(git rev-parse HEAD)
verify_tag() {
  local commit object status
  # GitHub signs the tag object for annotated tags and the commit for
  # lightweight tags. Both must resolve to the checkout we built.
  object=$(gh api "repos/$GH_REPO/git/ref/tags/$tag" --jq .object.sha)
  [[ $object =~ ^[0-9a-f]{40}$ && $object == "${tag_object:-$object}" ]] ||
    fail "$tag changed during publication"
  tag_object=$object
  commit=$(gh api "repos/$GH_REPO/commits/refs/tags/$tag" --jq .sha)
  [[ $commit == "$build" && ( $GITHUB_SHA == "$build" || $GITHUB_SHA == "$object" ) ]] ||
    fail "$tag moved since this build"
  status=$(gh api "repos/$GH_REPO/compare/$build...main" --jq .status)
  [[ $status == ahead || $status == identical ]] || fail "$tag is outside main"
}

cd dist
assets=(cumulus-aarch64-apple-darwin cumulus-aarch64-unknown-linux-musl
        cumulus-x86_64-unknown-linux-gnu cumulus-x86_64-unknown-linux-musl)
for asset in "${assets[@]}"; do
  [[ -f $asset && -s $asset && ! -L $asset ]] || fail "Missing binary $asset"
done
sha256sum "${assets[@]}" > SHA256SUMS
assets+=(SHA256SUMS)
expected=$(sha256sum "${assets[@]}" | jq -Rn '
  [inputs | split("  ") | {name: .[1], digest: ("sha256:" + .[0])}]')

verify_tag
# A lookup error must terminate the job, never imply that a draft is missing.
ids=$(gh api "repos/$GH_REPO/releases?per_page=100" --paginate --jq \
  ".[] | select(.tag_name == \"$tag\") | .id")
if [[ -z $ids ]]; then
  gh release create "$tag" --verify-tag --draft --title "Cumulus $tag" --generate-notes
elif [[ ! $ids =~ ^[0-9]+$ ]]; then
  fail "Multiple releases already use $tag"
fi

inspect() {
  gh release view "$tag" --json tagName,assets,isDraft,isPrerelease,isImmutable |
    jq -ce --arg tag "$tag" --argjson expected "$expected" '
      [.assets[] | {name, digest}] as $present |
      if .tagName != $tag or .isPrerelease or ($present - $expected) != [] or
         ($present | unique_by(.name) | length) != ($present | length) then
        error("Unexpected tag, release type, asset, or digest")
      else {draft: .isDraft, immutable: .isImmutable, missing: ($expected - $present | map(.name))}
      end'
}

state=$(inspect)
if [[ $(jq .draft <<<"$state") == true ]]; then
  for asset in "${assets[@]}"; do
    if jq -e --arg asset "$asset" '.missing | index($asset)' <<<"$state" > /dev/null; then
      gh release upload "$tag" "$asset"
    fi
  done
  state=$(inspect)
  jq -e '.draft and .missing == []' <<<"$state" > /dev/null || fail "Incomplete draft"
  verify_tag
  gh release edit "$tag" --draft=false
fi

state=$(inspect)
jq -e '.immutable and (.draft | not) and .missing == []' <<<"$state" > /dev/null ||
  fail "Expected a complete immutable release"
verify_tag
# The attestation can appear a little after publication. Check its signed
# tag and digests together, including the digest of SHA256SUMS.
for delay in 2 4 8 16 32 0; do
  if statement=$(gh release verify "$tag" --format json); then break; fi
  ((delay)) || fail "Release signature unavailable"
  sleep "$delay"
done
jq -e --arg repo "$GH_REPO" --arg tag "$tag" --arg object "$tag_object" \
  --argjson expected "$expected" '
    .verificationResult.statement |
    .predicate.repository == $repo and .predicate.tag == $tag and
    any(.subject[]; .uri == ("pkg:github/" + $repo + "@" + $tag) and .digest.sha1 == $object) and
    ([.subject[] | select(.name) | {name, digest: ("sha256:" + .digest.sha256)}] | sort_by(.name))
      == ($expected | sort_by(.name))' <<<"$statement" > /dev/null ||
  fail "Signed tag or assets differ from this build"
cat SHA256SUMS
