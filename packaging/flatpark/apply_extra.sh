#!/bin/sh
# Offline, at install time, inside org.freedesktop.Platform. The download is
# one top-level directory containing the executable filament-app. The directory
# name is not part of the contract, so it is renamed to app/.
set -eu

extra_root="${EXTRA_ROOT:-/app/extra}"
cd "$extra_root"

archive=filamentmail.tar.gz
[ -f "$archive" ] || { echo "missing extra-data: $archive" >&2; exit 1; }

rm -rf app stage
mkdir stage
# --no-same-owner: a system-wide install runs this as root with every
# capability dropped, and restoring the archive's owner aborts the unpack.
bsdtar --no-same-owner -xf "$archive" -C stage

# Exactly one top-level directory. Two trees, or files spilled at the top,
# are a layout change and must fail the update instead of installing.
set -- stage/*
[ "$#" -eq 1 ] && [ -d "$1" ] || {
    echo "expected exactly one top-level directory in $archive" >&2
    exit 1
}

mv "$1" app
rmdir stage
[ -x app/filament-app ] || {
    echo "app/filament-app is missing or not executable" >&2
    exit 1
}
rm -f "$archive"
