#!/usr/bin/env bash
# Tags a release: v<workspace version>, annotated, local only. Never pushes.
#
#   ./scripts/release.sh
#
# Then, after you have checked it:  git push origin v<version>
# CI (.github/workflows/release.yml) builds the tarballs and opens a DRAFT
# release with SHA256SUMS; the shared sign-release script signs it
# (SHA256SUMS.asc) and publishes the draft.
set -euo pipefail

cd "$(dirname "$0")/.."
die() { printf 'xx %s\n' "$*" >&2; exit 1; }

if [ "${1:-}" = "--help" ]; then sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 0; fi
[ $# -eq 0 ] || die "no arguments (see --help)"

[ -z "$(git status --porcelain)" ] || die "the working tree is not clean; commit or stash first"

VERSION=$(sed -n '/^\[workspace\.package\]/,/^\[/{s/^version *= *"\([^"]*\)".*/\1/p;}' Cargo.toml | head -n 1)
printf '%s' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$' \
    || die "Cargo.toml has no usable [workspace.package] version (got '$VERSION')"
TAG="v$VERSION"

if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then die "tag $TAG already exists; bump the version in Cargo.toml"; fi
# read-only look at the remote; a tag already pushed there must not be reused
REMOTE_TAG=$(git ls-remote --tags origin "refs/tags/$TAG") || die "could not read the tags on origin"
[ -z "$REMOTE_TAG" ] || die "tag $TAG already exists on origin; bump the version in Cargo.toml"

git tag -a "$TAG" -m "Cryptic Vaults $VERSION"
printf ':: tagged %s on %s\n' "$TAG" "$(git rev-parse --short HEAD)"
printf ':: check it, then push the tag (CI builds a draft release):\n   git push origin %s\n' "$TAG"
