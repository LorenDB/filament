#!/usr/bin/env bash
# Pack the SDK-built binary into the release tarball FlatPark downloads.
# Layout: filamentmail/filament-app
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
binary=$here/_build/files/bin/filament-app

if [[ ! -x $binary ]]; then
  echo "no binary at $binary. Run packaging/flatpak/build.sh first." >&2
  exit 1
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
if [[ -z $version ]]; then
  echo "could not read version from Cargo.toml" >&2
  exit 1
fi

out=${1:-$root/dist/filamentmail-${version}-linux-x86_64.tar.gz}
mkdir -p "$(dirname "$out")"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/filamentmail"
cp -a "$binary" "$work/filamentmail/filament-app"
chmod 755 "$work/filamentmail/filament-app"
tar -C "$work" -czf "$out" filamentmail

echo "$out"
sha256sum "$out"
stat -c '%s %n' "$out"
