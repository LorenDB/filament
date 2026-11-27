#!/usr/bin/env bash
# Regenerate cargo-sources.json after Cargo.lock changes. Flatpak builds have
# no network, so every crates.io dependency has to be listed here.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
generator=${FLATPAK_CARGO_GENERATOR:-/tmp/flatpak-cargo-generator.py}
url=https://raw.githubusercontent.com/flatpak/flatpak-builder-tools/master/cargo/flatpak-cargo-generator.py

if ! python3 -c 'import aiohttp, tomlkit' >/dev/null 2>&1; then
  echo "python3 needs the aiohttp and tomlkit modules." >&2
  echo "  python3 -m venv /tmp/fp-cargo-gen && /tmp/fp-cargo-gen/bin/pip install aiohttp tomlkit" >&2
  echo "  PATH=/tmp/fp-cargo-gen/bin:\$PATH $0" >&2
  exit 1
fi

if [[ ! -f $generator ]]; then
  curl -fsSL -o "$generator" "$url"
fi

python3 "$generator" "$root/Cargo.lock" -o "$here/cargo-sources.json"
sha256sum "$root/Cargo.lock" | awk '{print $1}' > "$here/cargo-sources.stamp"
echo "wrote $here/cargo-sources.json"
