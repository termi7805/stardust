#!/bin/sh
# Creates the draft release of a tag with every file of a folder: draft.sh TAG COMMIT DIST. Needs gh and never publishes.
set -eu
tag=$1 commit=$2 dist=$3
root=$(cd "$(dirname "$0")/.." && pwd)
notes=$(mktemp)
trap 'rm -f "$notes"' EXIT
python3 "$root/packaging/release.py" notes "$tag" "$commit" "$dist" "$notes"
(cd "$dist" && sha256sum --check --strict SHA256SUMS)

existing=$(gh api --paginate "repos/$GH_REPO/releases" --jq '.[].tag_name')
if printf '%s\n' "$existing" | grep -Fxq -- "$tag"; then
    echo "$tag already has a release. Its files are not replaced: delete it first or use another version." >&2
    exit 1
fi
set -- --draft --verify-tag --title "Stardust ${tag#v}" --notes-file "$notes"
case $tag in *-rc.*) set -- "$@" --prerelease --latest=false ;; esac
uploaded=$(mktemp)
trap 'rm -f "$notes" "$uploaded"' EXIT
if ! gh release create "$tag" "$@" "$dist"/* ||
    ! gh release view "$tag" --json assets --jq '.assets[] | (.digest | ltrimstr("sha256:")) + "  " + .name' >"$uploaded" ||
    ! grep -v '  SHA256SUMS$' "$uploaded" | LC_ALL=C sort -k 2 | cmp - "$dist/SHA256SUMS"; then
    echo "The draft was not complete, so it is deleted" >&2
    gh release delete "$tag" --yes || true
    exit 1
fi
