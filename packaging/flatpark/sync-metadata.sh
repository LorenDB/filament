#!/usr/bin/env bash
# Refresh the FlatPark directory's copies of the desktop entry, metainfo,
# icon, and license texts. assets/ and the repo root are canonical.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

install -Dm644 "$root/assets/dev.lorendb.FilamentMail.desktop" \
    "$here/dev.lorendb.FilamentMail.desktop"
install -Dm644 "$root/assets/dev.lorendb.FilamentMail.metainfo.xml" \
    "$here/dev.lorendb.FilamentMail.metainfo.xml"
install -Dm644 "$root/assets/icons/filamentmail.svg" \
    "$here/dev.lorendb.FilamentMail.svg"
for size in 16 22 24 32 48; do
    install -Dm644 "$root/assets/icons/filamentmail-$size.svg" \
        "$here/icons/${size}x${size}/dev.lorendb.FilamentMail.svg"
done
install -Dm644 "$root/LICENSE" "$here/LICENSE"
install -Dm644 "$root/patches/xattr/LICENSE-MIT" \
    "$here/licenses/xattr/LICENSE-MIT"
install -Dm644 "$root/patches/xattr/LICENSE-APACHE" \
    "$here/licenses/xattr/LICENSE-APACHE"

echo "synced metadata into $here"
