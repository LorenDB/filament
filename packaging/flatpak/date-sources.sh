#!/usr/bin/env bash
# Date a fresh checkout's files so a build with a restored compiler cache (a
# FLATPAK_CACHE_DIR, or the Android job's target directory) recompiles only
# what changed since the cached build.
#
#   packaging/flatpak/date-sources.sh <cache dir>
#
# Cargo rebuilds a path crate (the workspace crates and patches/) when one of
# its files is newer than that crate's last build. A fresh checkout dates every
# file now, so every path crate, and everything built on them, would rebuild.
# This dates every tracked file 2000-01-01, then dates the files that changed
# since the commit the cache was built from (<cache dir>/source-rev) now.
# Without that commit it leaves the dates alone: a full rebuild of the path
# crates is slow, never wrong.
set -euo pipefail

cache=${1:?usage: $0 <cache dir>}
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

built=$(cat "$cache/source-rev" 2>/dev/null || true)
if [[ -z $built ]]; then
  echo "No cached build to reuse."
  exit 0
fi
if ! git cat-file -e "$built^{commit}" 2>/dev/null &&
  ! git fetch --quiet --depth=1 origin "$built"; then
  echo "Cannot fetch $built, which the cache was built from; every path crate rebuilds." >&2
  exit 0
fi

changed=$(mktemp)
trap 'rm -f "$changed"' EXIT
git diff --name-only -z --no-renames --diff-filter=d "$built" HEAD > "$changed"

git ls-files -z | xargs -0 touch -h -d 2000-01-01T00:00:00Z --
xargs -0 -r touch -h -- < "$changed"
echo "Cache built from $built; $(tr -cd '\0' < "$changed" | wc -c) files changed since."
