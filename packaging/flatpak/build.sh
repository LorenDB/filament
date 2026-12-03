#!/usr/bin/env bash
# Compile one Filament app with the Freedesktop 26.08 SDK and, with --install,
# install the result for the current user.
#
#   packaging/flatpak/build.sh <app> [--install]
#
# <app> is mail, edit, mcp, or wallpapers. The build lands in
# packaging/flatpak/_build/<app>, where make-repo.sh picks it up.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

usage() {
  echo "usage: $0 mail|edit|mcp|wallpapers [--install]" >&2
  exit 2
}

app=${1:-}
case $app in
  mail) app_id=dev.lorendb.FilamentMail ;;
  edit) app_id=dev.lorendb.FilamentEdit ;;
  mcp) app_id=dev.lorendb.FilamentMCP ;;
  wallpapers) app_id=dev.lorendb.FilamentWallpapers ;;
  *) usage ;;
esac
install_app=0
if [[ ${2:-} == --install ]]; then
  install_app=1
elif [[ -n ${2:-} ]]; then
  usage
fi

stamp=$(sha256sum "$root/Cargo.lock" | awk '{print $1}')
recorded=$(cat "$here/cargo-sources.stamp" 2>/dev/null || true)
if [[ $stamp != "$recorded" ]]; then
  echo "Cargo.lock does not match packaging/flatpak/cargo-sources.stamp." >&2
  echo "Run packaging/flatpak/update-cargo-sources.sh and commit both files." >&2
  exit 1
fi

stage=$here/stage
rm -rf "$stage"
mkdir -p "$stage"
tar -C "$root" \
  --exclude ./target \
  --exclude ./.git \
  --exclude ./.flatpak-builder \
  --exclude ./android \
  --exclude ./packaging/flatpak/stage \
  --exclude ./packaging/flatpak/_build \
  --exclude ./packaging/flatpak/_site \
  --exclude ./packaging/flatpak/repo \
  --exclude ./packaging/flatpak/cargo-sources.json \
  -cf - . | tar -C "$stage" -xf -

# FLATPAK_CACHE_DIR=<dir> keeps compiler output in <dir> between builds:
# flatpak-builder --ccache mounts it at /run/ccache, where the manifests put
# Cargo's target directory, so the next build only recompiles what changed.
# CI saves and restores it. Cargo judges path crates by modification time, so
# it is only correct when unchanged files keep their dates (see date-sources.sh).
#
# FLATPAK_INSTALL_DEPS=0 builds with the SDK already installed instead of
# installing or updating it from Flathub first. CI installs it itself.
args=(
  --user
  --force-clean
  --keep-build-dirs
  --disable-rofiles-fuse
)
if [[ ${FLATPAK_INSTALL_DEPS:-1} != 0 ]]; then
  args+=(--install-deps-from=flathub)
fi
# flatpak-builder sets SOURCE_DATE_EPOCH to the manifest's modification time
# unless told otherwise. Build scripts that compile C rerun when it changes,
# taking everything that depends on them along, so CI pins it.
if [[ -n ${SOURCE_DATE_EPOCH:-} ]]; then
  args+=(--override-source-date-epoch="$SOURCE_DATE_EPOCH")
fi
cache_dir=${FLATPAK_CACHE_DIR:-}
if [[ -n $cache_dir ]]; then
  mkdir -p "$cache_dir"
  cache_dir=$(cd "$cache_dir" && pwd)
  args+=(--ccache)
fi
if [[ $install_app -eq 1 ]]; then
  args+=(--install)
fi
args+=("$here/_build/$app" "$here/$app_id.yml")

if command -v flatpak-builder >/dev/null 2>&1; then
  if [[ -n $cache_dir ]]; then
    export CCACHE_DIR=$cache_dir
  fi
  flatpak-builder "${args[@]}"
else
  # The app's wrapper points flatpak-builder at the host flatpak and the
  # host user repository. Overriding --command skips that and cannot see
  # the flathub remote.
  run_args=(--filesystem="$root")
  if [[ -n $cache_dir ]]; then
    run_args+=(--filesystem="$cache_dir" --env=CCACHE_DIR="$cache_dir")
  fi
  flatpak run "${run_args[@]}" org.flatpak.Builder "${args[@]}"
fi
