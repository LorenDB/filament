#!/usr/bin/env bash
# Latest stable GitHub release of LorenDB/filamentmail.
# Stdout is JSON only. Logs go to stderr. No hashing.
#
# The asset name is what packaging/flatpak/make-tarball.sh writes:
#   filamentmail-<version>-linux-x86_64.tar.gz
# filename in the JSON stays filamentmail.tar.gz, matching the manifest.
set -euo pipefail

repo="LorenDB/filamentmail"

need() { command -v "$1" >/dev/null 2>&1 || { echo "missing command: $1" >&2; exit 1; }; }
need curl
need jq

rel="$(curl -fsSL ${GITHUB_TOKEN:+-H "Authorization: Bearer $GITHUB_TOKEN"} \
        "https://api.github.com/repos/$repo/releases/latest")"

tag="$(jq -r '.tag_name' <<<"$rel")"
version="${tag#v}"
date="$(jq -r '.published_at' <<<"$rel" | cut -c1-10)"
prerelease="$(jq -r '.prerelease' <<<"$rel")"

if [[ ! $version =~ ^[0-9]+(\.[0-9]+)+$ || $prerelease != false ]]; then
    echo "latest release $tag is not a stable version" >&2
    exit 1
fi

mapfile -t urls < <(jq -r --arg v "$version" \
    '.assets[] | select(.name == ("filamentmail-" + $v + "-linux-x86_64.tar.gz")) | .browser_download_url' \
    <<<"$rel")

if [[ ${#urls[@]} -ne 1 || -z ${urls[0]} || ${urls[0]} == null ]]; then
    echo "expected exactly one filamentmail-${version}-linux-x86_64.tar.gz in $tag" >&2
    exit 1
fi

echo "resolved filamentmail $version ($date): ${urls[0]}" >&2

jq -n --arg v "$version" --arg d "$date" --arg u "${urls[0]}" \
    '{version:$v, releaseDate:$d, sources:[{filename:"filamentmail.tar.gz", url:$u}]}'
