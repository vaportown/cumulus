#!/usr/bin/env bash
# After publishing a release, run bash packaging/pin-release.sh vX.Y.Z with a
# signed-in GitHub CLI and jq. Review the manifest diff and commit it with the
# action. Consumers pin that action commit separately from the source commit.
set -euo pipefail
export LC_ALL=C GH_HOST=github.com GH_REPO=vaportown/cumulus GH_PROMPT_DISABLED=1
unset CDPATH
fail() { printf '%s\n' "$*" >&2; exit 1; }
[[ $# == 1 && $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Supply one release tag vX.Y.Z"
tag=$1
here=$(cd -P -- "$(dirname -- "$0")" && pwd)
manifest=$here/release-digests.txt
[[ ! -L $manifest && ( ! -e $manifest || -f $manifest ) ]] || fail "Invalid manifest path"

release=$(gh release view "$tag" --json tagName,isDraft,isPrerelease,isImmutable,assets)
signed=$(gh release verify "$tag" --format json)
ref=$(gh api "repos/$GH_REPO/git/ref/tags/$tag")
object=$(jq -er --arg ref "refs/tags/$tag" 'select(.ref == $ref) | .object.sha' <<< "$ref")
[[ $object =~ ^[0-9a-f]{40}$ ]] || fail "Invalid tag object"

# Resolve the object GitHub signed, including annotated tags. Never use the
# release's target branch as the source commit.
case $(jq -er '.object.type' <<< "$ref") in
  commit) commit=$object ;;
  tag)
    commit=$(gh api "repos/$GH_REPO/git/tags/$object" |
      jq -er --arg object "$object" --arg tag "$tag" '
        select(.sha == $object and .tag == $tag and .object.type == "commit") | .object.sha')
    ;;
  *) fail "Expected a commit or annotated tag" ;;
esac
[[ $commit =~ ^[0-9a-f]{40}$ ]] || fail "Invalid source commit"
status=$(gh api "repos/$GH_REPO/compare/$commit...main" --jq .status)
[[ $status == ahead || $status == identical ]] || fail "Release commit is outside main"

next=$(mktemp "$here/.release-digests.XXXXXXXX")
trap 'rm -f -- "$next"' EXIT
jq -ner --arg repo "$GH_REPO" --arg tag "$tag" --arg object "$object" --arg commit "$commit" \
  --argjson release "$release" --argjson signed "$signed" '
    ["SHA256SUMS", "cumulus-aarch64-apple-darwin", "cumulus-aarch64-unknown-linux-musl",
     "cumulus-x86_64-unknown-linux-gnu", "cumulus-x86_64-unknown-linux-musl"] as $names |
    ($release.assets | map({name,digest}) | sort_by(.name)) as $assets |
    $signed.verificationResult.statement as $statement |
    ($statement.subject | map(select(.name) |
      {name, digest: ("sha256:" + .digest.sha256)}) | sort_by(.name)) as $attested |
    if $release.tagName == $tag and $release.isDraft == false and
       $release.isPrerelease == false and $release.isImmutable == true and
       ($assets | map(.name)) == $names and
       all($assets[]; .digest | test("^sha256:[0-9a-f]{64}\\z")) and
       $statement.predicate.repository == $repo and $statement.predicate.tag == $tag and
       ($statement.subject | length) == ($names | length) + 1 and
       any($statement.subject[]; .uri == ("pkg:github/" + $repo + "@" + $tag)
          and .digest.sha1 == $object) and $attested == $assets
    then "tag \($tag)", "tag-object \($object)", "commit \($commit)",
         ($assets[] | "\(.name) \(.digest[7:])")
    else error("Release, signed tag, or asset verification failed")
    end' > "$next"
mv -f -- "$next" "$manifest"
trap - EXIT
